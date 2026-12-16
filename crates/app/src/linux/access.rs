//! Reading and pressing an app's buttons and fields through AT-SPI, the
//! accessibility bus that GTK, Qt, Firefox and Chromium speak.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_io::Timer;
use freefall_core::abort::Abort;
use freefall_core::desktop::{Element, Handle, Rect, Window, WindowId};
use futures_util::future::{join_all, select};
use futures_util::{FutureExt, join, pin_mut};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};
use zbus::{Connection, Proxy};

use super::process;

const CALL_LIMIT: Duration = Duration::from_millis(900);
const WALK_LIMIT: Duration = Duration::from_millis(900);
/// For one whole look at an app, however slowly it answers.
const LOOK_LIMIT: Duration = Duration::from_millis(2500);
/// For turning accessibility on or off.
const SWITCH_LIMIT: Duration = Duration::from_millis(1500);
const DESCRIBE_LIMIT: Duration = Duration::from_millis(1000);
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 60;
const AT_ONCE: usize = 96;
const VALUE_CHARS: i32 = 200;
const WINDOW_COORDS: u32 = 1;

const A11Y: &str = "org.a11y.atspi";
const ROOT: &str = "/org/a11y/atspi/accessible/root";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Node {
    bus: String,
    path: OwnedObjectPath,
}

/// The accessible window of a window on screen.
#[derive(Clone)]
struct Frame {
    node: Node,
    /// How far its coordinates are from the desktop's.
    dx: f64,
    dy: f64,
}

/// Counts connections. A restarted bus hands out the same names again, so a
/// handle is good only for the connection it came from.
static CONNECTIONS: AtomicU64 = AtomicU64::new(0);

impl Node {
    fn handle(&self, connection: u64, frame: &Node) -> Handle {
        let (path, frame) = (self.path.as_str(), frame.path.as_str());
        Handle(format!("{connection}|{frame}|{}|{path}", self.bus))
    }

    fn from_handle(handle: &Handle, connection: u64) -> Option<Node> {
        let (from, rest) = handle.0.split_once('|')?;
        let (_, rest) = rest.split_once('|')?;
        let (bus, path) = rest.split_once('|')?;
        if from.parse() != Ok(connection) {
            return None;
        }
        Some(Node {
            bus: bus.into(),
            path: ObjectPath::try_from(path).ok()?.into(),
        })
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct States(u64);

impl States {
    const ACTIVE: u32 = 1;
    const CHECKED: u32 = 4;
    const EDITABLE: u32 = 7;
    const ENABLED: u32 = 8;
    const FOCUSABLE: u32 = 11;
    const FOCUSED: u32 = 12;
    const MULTI_LINE: u32 = 17;
    const SENSITIVE: u32 = 24;
    const SHOWING: u32 = 25;
    const CHECKABLE: u32 = 41;

    fn has(self, bit: u32) -> bool {
        self.0 & (1 << bit) != 0
    }
}

/// AT-SPI role numbers to the few roles the model is told about.
fn role(number: u32) -> &'static str {
    match number {
        40 | 60 | 61 | 77 | 79 | 12 | 76 => "field",
        43 | 62 | 129 => "button",
        88 => "link",
        37 => "tab",
        8 | 33 | 35 | 45 | 59 => "menuitem",
        56 | 10 | 57 | 47 | 58 => "cell",
        32 | 90 | 91 | 13 => "row",
        7 | 130 => "checkbox",
        44 => "radio",
        11 => "combobox",
        15 | 51 | 52 => "slider",
        29 | 73 | 81 | 83 | 101 | 116 | 64 => "text",
        26 | 27 => "image",
        16 | 23 | 69 | 2 | 19 | 9 | 22 | 28 => "window",
        _ => "group",
    }
}
const PASSWORD_TEXT: u32 = 40;

#[derive(Debug, Clone)]
struct Seen {
    node: Node,
    role_number: u32,
    states: States,
    rect: Rect,
    depth: usize,
    parent: Option<usize>,
}

pub struct Access {
    bus: Connection,
    connection: u64,
    apps: HashMap<u32, String>,
    /// Does this bus name belong to that process? Names are never used twice.
    kin: RefCell<HashMap<(String, u32), bool>>,
    /// A call went unanswered during this look.
    unheard: Cell<bool>,
    /// This look ended before everything was seen.
    cut_short: Cell<bool>,
    /// The window that has the keyboard.
    pub active: Option<WindowId>,
    abort: Abort,
}

/// Runs on this thread; every call is given up on after `CALL_LIMIT`.
fn wait<T>(work: impl Future<Output = T>) -> T {
    zbus::block_on(work)
}

async fn in_time<T>(limit: Duration, work: impl Future<Output = T>) -> Option<T> {
    let timer = Timer::after(limit).fuse();
    let work = work.fuse();
    pin_mut!(timer, work);
    match select(work, timer).await {
        futures_util::future::Either::Left((result, _)) => Some(result),
        futures_util::future::Either::Right(_) => None,
    }
}

/// For work that only reads. Ends early when the user stops the agent.
async fn look<T>(abort: &Abort, work: impl Future<Output = T>) -> Option<T> {
    let patience = async {
        let end = Instant::now() + LOOK_LIMIT;
        while abort.check().is_ok() && Instant::now() < end {
            Timer::after(Duration::from_millis(20)).await;
        }
    }
    .fuse();
    let work = work.fuse();
    pin_mut!(patience, work);
    match select(work, patience).await {
        futures_util::future::Either::Left((result, _)) => Some(result),
        futures_util::future::Either::Right(_) => None,
    }
}

impl Access {
    pub fn connect(abort: Abort) -> Result<Access, String> {
        let joining = look(&abort, Access::join(abort.clone()));
        wait(joining).unwrap_or_else(|| Err("the accessibility bus does not answer".into()))
    }

    async fn join(abort: Abort) -> Result<Access, String> {
        let session = Connection::session()
            .await
            .map_err(|e| format!("no session bus: {e}"))?;
        let launcher = Proxy::new(&session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus")
            .await
            .map_err(|e| e.to_string())?;
        let address: String = launcher
            .call("GetAddress", &())
            .await
            .map_err(|e| format!("accessibility is not running (at-spi2-core): {e}"))?;
        let bus = async {
            let address: zbus::Address = address.as_str().try_into()?;
            zbus::connection::Builder::address(address)?.build().await
        };
        let bus = bus
            .await
            .map_err(|e| format!("cannot join the accessibility bus: {e}"))?;
        Ok(Access {
            bus,
            connection: CONNECTIONS.fetch_add(1, Ordering::Relaxed),
            apps: HashMap::new(),
            kin: RefCell::default(),
            unheard: Cell::default(),
            cut_short: Cell::default(),
            active: None,
            abort,
        })
    }

    /// Does the bus still answer?
    pub fn alive(&self) -> bool {
        wait(async {
            let ask = async {
                let bus = zbus::fdo::DBusProxy::new(&self.bus).await?;
                Ok(bus.get_id().await?)
            };
            self.heard(ask).await.is_some()
        })
    }

    /// Apps can hang parts of other programs into their tree. Only what runs
    /// under the app itself, like a browser's page process, is the app's.
    async fn within(&self, node: &Node, pid: u32) -> bool {
        let key = (node.bus.clone(), pid);
        if let Some(known) = self.kin.borrow().get(&key) {
            return *known;
        }
        let Some(owner) = self.pid_of(&node.bus).await else {
            return false;
        };
        let within = process::belongs_to(owner, pid);
        self.kin.borrow_mut().insert(key, within);
        within
    }

    /// The answer to one call. Remembers when there was none in time.
    async fn heard<T>(&self, call: impl Future<Output = zbus::Result<T>>) -> Option<T> {
        match in_time(CALL_LIMIT, call).await {
            Some(answer) => answer.ok(),
            None => {
                self.unheard.set(true);
                None
            }
        }
    }

    async fn proxy(&self, node: &Node, interface: &'static str) -> zbus::Result<Proxy<'static>> {
        zbus::proxy::Builder::new(&self.bus)
            .destination(node.bus.clone())?
            .path(node.path.clone())?
            .interface(format!("{A11Y}.{interface}"))?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
    }

    async fn call<T>(&self, node: &Node, interface: &'static str, method: &'static str) -> Option<T>
    where
        T: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        self.call_with(node, interface, method, &()).await
    }

    async fn call_with<B, T>(
        &self,
        node: &Node,
        interface: &'static str,
        method: &'static str,
        body: &B,
    ) -> Option<T>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        T: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        self.heard(async { self.proxy(node, interface).await?.call(method, body).await })
            .await
    }

    async fn text_property(&self, node: &Node, name: &'static str) -> String {
        let read = async {
            let proxy = self.proxy(node, "Accessible").await?;
            proxy.get_property::<String>(name).await
        };
        self.heard(read).await.unwrap_or_default()
    }

    async fn children(&self, node: &Node) -> Vec<Node> {
        let found: Vec<(String, OwnedObjectPath)> = self
            .call(node, "Accessible", "GetChildren")
            .await
            .unwrap_or_default();
        let real = |path: &OwnedObjectPath| !path.as_str().ends_with("/null");
        found
            .into_iter()
            .filter(|(_, path)| real(path))
            .map(|(bus, path)| Node { bus, path })
            .collect()
    }

    async fn own_children(&self, node: &Node, pid: u32) -> Vec<Node> {
        let mut own = self.children(node).await;
        for i in (0..own.len()).rev() {
            if !self.within(&own[i], pid).await {
                own.remove(i);
            }
        }
        own
    }

    async fn states(&self, node: &Node) -> States {
        let words: Vec<u32> = self
            .call(node, "Accessible", "GetState")
            .await
            .unwrap_or_default();
        let word = |i: usize| words.get(i).copied().unwrap_or(0) as u64;
        States(word(0) | word(1) << 32)
    }

    async fn extents(&self, node: &Node) -> Option<Rect> {
        let (x, y, w, h): (i32, i32, i32, i32) = self
            .call_with(node, "Component", "GetExtents", &WINDOW_COORDS)
            .await?;
        (w > 0 && h > 0 && x > i32::MIN / 2).then_some(Rect {
            x: x as f64,
            y: y as f64,
            w: w as f64,
            h: h as f64,
        })
    }

    async fn look(
        &self,
        node: Node,
        pid: u32,
        depth: usize,
        parent: Option<usize>,
    ) -> Option<(Seen, Vec<Node>)> {
        let (role_number, states, rect, children) = join!(
            self.call::<u32>(&node, "Accessible", "GetRole"),
            self.states(&node),
            self.extents(&node),
            self.own_children(&node, pid)
        );
        let seen = Seen {
            node,
            role_number: role_number?,
            states,
            rect: rect.unwrap_or_default(),
            depth,
            parent,
        };
        Some((seen, children))
    }

    /// The bus name of the app with this process id.
    async fn app(&mut self, pid: u32) -> Option<String> {
        if let Some(bus) = self.apps.get(&pid)
            && self.pid_of(bus).await == Some(pid)
        {
            return Some(bus.clone());
        }
        let registry = Node {
            bus: format!("{A11Y}.Registry"),
            path: ObjectPath::try_from(ROOT).ok()?.into(),
        };
        let apps = self.children(&registry).await;
        let pids = join_all(apps.iter().map(|app| self.pid_of(&app.bus))).await;
        self.apps = pids
            .into_iter()
            .zip(apps)
            .filter_map(|(pid, app)| Some((pid?, app.bus)))
            .collect();
        self.apps.get(&pid).cloned()
    }

    async fn pid_of(&self, bus: &str) -> Option<u32> {
        let ask = async {
            let proxy = zbus::fdo::DBusProxy::new(&self.bus).await?;
            Ok(proxy
                .get_connection_unix_process_id(bus.try_into().map_err(zbus::Error::from)?)
                .await?)
        };
        self.heard(ask).await
    }

    /// The accessible window behind a Hyprland window.
    async fn frame(&mut self, window: &Window) -> Result<Frame, String> {
        self.find_frame(window)
            .await
            .unwrap_or_else(|| Err("this app does not share its controls".into()))
    }

    async fn find_frame(&mut self, window: &Window) -> Option<Result<Frame, String>> {
        let bus = self.app(window.process.pid).await?;
        let root = Node {
            bus,
            path: ObjectPath::try_from(ROOT).ok()?.into(),
        };
        let frames = self.own_children(&root, window.process.pid).await;
        let facts = join_all(frames.iter().map(|f| async {
            let (name, rect, states) = join!(
                self.text_property(f, "Name"),
                self.extents(f),
                self.states(f)
            );
            (name, rect, states)
        }))
        .await;
        let near = |r: &Rect| (r.w - window.rect.w).abs() + (r.h - window.rect.h).abs();
        let score = |(name, rect, states): &(String, Option<Rect>, States)| {
            let titled = !name.is_empty() && *name == window.title;
            let size = rect.as_ref().map_or(1e6, near);
            (!titled, !states.has(States::SHOWING), size as i64)
        };
        let top = facts.iter().map(score).min()?;
        let mut alike: Vec<usize> = (0..frames.len())
            .filter(|i| score(&facts[*i]) == top)
            .collect();
        if alike.len() > 1 {
            // Two windows with one title and one size: one may be in front.
            let in_front = self.active == Some(window.id);
            alike.retain(|i| facts[*i].2.has(States::ACTIVE) == in_front);
        }
        let [best] = alike[..] else {
            return Some(Err(
                "stale_target: two windows of this app look the same".into()
            ));
        };
        let frame = facts[best].1.unwrap_or(Rect {
            w: window.rect.w,
            h: window.rect.h,
            ..Default::default()
        });
        // A floating GTK window counts its invisible shadow as its own.
        let margin = |outer: f64, inner: f64| {
            if outer > inner {
                (outer - inner) / 2.0
            } else {
                0.0
            }
        };
        let dx = window.rect.x - frame.x - margin(frame.w, window.rect.w);
        let dy = window.rect.y - frame.y - margin(frame.h, window.rect.h);
        Some(Ok(Frame {
            node: frames[best].clone(),
            dx,
            dy,
        }))
    }

    /// Breadth first over everything showing, limited in time and size.
    /// `inside`: skip branches that cannot hold this point.
    async fn walk(&self, top: Node, pid: u32, inside: Option<(f64, f64)>) -> Vec<Seen> {
        let end = Instant::now() + WALK_LIMIT;
        let mut seen: Vec<Seen> = Vec::new();
        let mut level = vec![(top, None)];
        let mut depth = 0;
        while !level.is_empty() && depth < MAX_DEPTH {
            let mut next = Vec::new();
            for batch in level.chunks(AT_ONCE) {
                if seen.len() >= MAX_NODES || Instant::now() > end {
                    self.cut_short.set(true);
                    return seen;
                }
                let looks = batch
                    .iter()
                    .map(|(node, parent)| self.look(node.clone(), pid, depth, *parent));
                for (one, children) in join_all(looks).await.into_iter().flatten() {
                    let hidden = depth > 0 && !one.states.has(States::SHOWING);
                    let elsewhere =
                        inside.is_some_and(|(x, y)| one.rect.w > 0.0 && !one.rect.contains(x, y));
                    // Menus stick out of their parents, so only leaf-like
                    // boxes may rule out what is under them.
                    let may_stick_out =
                        matches!(role(one.role_number), "menuitem" | "combobox" | "window");
                    if hidden || (elsewhere && !may_stick_out) {
                        continue;
                    }
                    let index = seen.len();
                    seen.push(one);
                    next.extend(children.into_iter().map(|c| (c, Some(index))));
                }
            }
            level = next;
            depth += 1;
        }
        if !level.is_empty() {
            self.cut_short.set(true);
        }
        seen
    }

    async fn describe(&self, seen: &Seen, pid: u32, frame: &Frame) -> Element {
        let node = &seen.node;
        let role = role(seen.role_number);
        let secret = seen.role_number == PASSWORD_TEXT
            || (role == "field" && self.hides_its_text(node).await);
        let (mut name, description, value) = join!(
            self.text_property(node, "Name"),
            self.text_property(node, "Description"),
            self.value(seen, role, secret)
        );
        let description = if role == "field" && description.is_empty() {
            let mut extra: HashMap<String, String> = self
                .call(node, "Accessible", "GetAttributes")
                .await
                .unwrap_or_default();
            extra.remove("placeholder-text").unwrap_or_default()
        } else {
            description
        };
        if name.is_empty() && !matches!(role, "field" | "group" | "window") {
            name = self.own_text(node).await;
        }
        if name.is_empty() && !matches!(role, "field" | "group" | "window") {
            name = self.name_from_inside(node, pid).await;
        }
        let clean = |s: String| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(200)
                .collect::<String>()
        };
        let r = seen.rect;
        Element {
            handle: node.handle(self.connection, &frame.node),
            role,
            name: clean(name),
            description: clean(description),
            value,
            enabled: seen.states.has(States::ENABLED) || seen.states.has(States::SENSITIVE),
            secret,
            rect: Rect {
                x: r.x + frame.dx,
                y: r.y + frame.dy,
                ..r
            },
        }
    }

    /// GTK 4 gives a password box the role of a plain one. Its text then
    /// reads back as bullets, which is enough to recognise it.
    async fn hides_its_text(&self, node: &Node) -> bool {
        let text: String = self
            .call_with(node, "Text", "GetText", &(0i32, 1i32))
            .await
            .unwrap_or_default();
        text.chars().next().is_some_and(|c| "•●∙".contains(c))
    }

    async fn value(&self, seen: &Seen, role: &str, secret: bool) -> Option<String> {
        let states = seen.states;
        match role {
            _ if secret => None,
            "field" => {
                let text = self.text(&seen.node, VALUE_CHARS).await?;
                (!text.is_empty()).then_some(text)
            }
            "slider" => {
                let read = async {
                    let proxy = self.proxy(&seen.node, "Value").await?;
                    proxy.get_property::<f64>("CurrentValue").await
                };
                self.heard(read).await.map(|v| format!("{v}"))
            }
            "checkbox" | "radio" => Some(
                if states.has(States::CHECKED) {
                    "on"
                } else {
                    "off"
                }
                .into(),
            ),
            "button" | "menuitem" if states.has(States::CHECKABLE) => Some(
                if states.has(States::CHECKED) {
                    "on"
                } else {
                    "off"
                }
                .into(),
            ),
            _ => None,
        }
    }

    /// The first characters. Firefox refuses to read past the end.
    async fn text(&self, node: &Node, at_most: i32) -> Option<String> {
        let count = async {
            let proxy = self.proxy(node, "Text").await?;
            proxy.get_property::<i32>("CharacterCount").await
        };
        let end = self.heard(count).await?.min(at_most);
        self.call_with(node, "Text", "GetText", &(0i32, end)).await
    }

    /// Firefox keeps the words of headings and buttons in their text only.
    async fn own_text(&self, node: &Node) -> String {
        const PLACE_OF_A_CHILD: char = '\u{fffc}';
        let text = self.text(node, 200).await.unwrap_or_default();
        text.replace(PLACE_OF_A_CHILD, " ").trim().to_string()
    }

    async fn name_from_inside(&self, node: &Node, pid: u32) -> String {
        let mut level = vec![node.clone()];
        for _ in 0..3 {
            let children = join_all(level.iter().map(|n| self.own_children(n, pid))).await;
            level = children.into_iter().flatten().take(12).collect();
            let names = join_all(level.iter().map(|n| self.text_property(n, "Name"))).await;
            let name = names
                .into_iter()
                .filter(|n| !n.trim().is_empty())
                .take(4)
                .collect::<Vec<_>>()
                .join(" ");
            if !name.is_empty() {
                return name;
            }
        }
        String::new()
    }

    /// Runs a look at `window`, given up on when it takes too long.
    fn looking<T>(
        &mut self,
        work: impl AsyncFnOnce(&mut Access) -> Result<T, String>,
    ) -> Result<T, String> {
        let abort = self.abort.clone();
        self.unheard.set(false);
        self.cut_short.set(false);
        let seen = wait(look(&abort, work(self)));
        abort.check()?;
        seen.unwrap_or_else(|| Err("stale_target: the app does not answer".into()))
    }

    /// The same, when half an answer is no answer: what was not heard may be
    /// the very thing that had to be known.
    fn looking_closely<T>(
        &mut self,
        work: impl AsyncFnOnce(&mut Access) -> Result<T, String>,
    ) -> Result<T, String> {
        let seen = self.looking(work)?;
        if self.unheard.get() {
            return Err("stale_target: the app does not answer".into());
        }
        Ok(seen)
    }

    pub fn elements(&mut self, window: &Window) -> Result<Vec<Element>, String> {
        let pid = window.process.pid;
        self.looking(async |access| {
            let frame = access.frame(window).await?;
            let seen = access.walk(frame.node.clone(), pid, None).await;
            let listed: Vec<&Seen> = seen
                .iter()
                .filter(|s| !matches!(role(s.role_number), "group" | "window") && s.rect.w > 0.0)
                .collect();
            let end = Instant::now() + DESCRIBE_LIMIT;
            let mut out = Vec::with_capacity(listed.len());
            for batch in listed.chunks(AT_ONCE) {
                let all = batch.iter().map(|s| access.describe(s, pid, &frame));
                out.extend(join_all(all).await);
                if Instant::now() > end {
                    break;
                }
            }
            Ok(out)
        })
    }

    /// What a click at this place on the desktop would reach.
    pub fn element_at(
        &mut self,
        window: &Window,
        x: f64,
        y: f64,
    ) -> Result<Option<Element>, String> {
        let pid = window.process.pid;
        self.looking_closely(async |access| {
            let Some(frame) = access.find_frame(window).await.transpose()? else {
                return Ok(None);
            };
            let (x, y) = (x - frame.dx, y - frame.dy);
            let seen = access.walk(frame.node.clone(), pid, Some((x, y))).await;
            if access.cut_short.get() {
                return Err("stale_target: the app has too much to look through".into());
            }
            let here = (0..seen.len()).filter(|i| seen[*i].rect.contains(x, y));
            let mut at = here.max_by_key(|i| (seen[*i].depth, *i));
            while let Some(i) = at {
                let one = &seen[i];
                let found = match role(one.role_number) {
                    "window" => break,
                    // A label or a box counts only when a click does something.
                    "group" | "text" | "image" => {
                        exact_press(&access.action_names(&one.node).await).is_some()
                    }
                    _ => true,
                };
                if found {
                    return Ok(Some(access.describe(one, pid, &frame).await));
                }
                at = one.parent;
            }
            Ok(None)
        })
    }

    pub fn reread(&mut self, window: &Window, handle: &Handle) -> Result<Option<Element>, String> {
        let pid = window.process.pid;
        let Some(node) = Node::from_handle(handle, self.connection) else {
            return Ok(None);
        };
        self.looking_closely(async |access| {
            let Some(frame) = access.find_frame(window).await.transpose()? else {
                return Ok(None);
            };
            let same_window = node.handle(access.connection, &frame.node) == *handle;
            if !same_window || !access.within(&node, pid).await {
                return Ok(None);
            }
            match access.look(node, pid, 0, None).await {
                Some((seen, _)) if seen.states.has(States::SHOWING) => {
                    Ok(Some(access.describe(&seen, pid, &frame).await))
                }
                _ => Ok(None),
            }
        })
    }

    async fn action_names(&self, node: &Node) -> Vec<String> {
        let read = async {
            let proxy = self.proxy(node, "Action").await?;
            proxy.get_property::<i32>("NActions").await
        };
        let count = self.heard(read).await.unwrap_or(0).min(16);
        let mut names = Vec::new();
        for i in 0..count {
            names.push(
                self.call_with::<_, String>(node, "Action", "GetName", &i)
                    .await
                    .unwrap_or_default(),
            );
        }
        names
    }

    pub fn press(&mut self, handle: &Handle) -> bool {
        wait(async {
            let Some(node) = Node::from_handle(handle, self.connection) else {
                return false;
            };
            let Some(which) = pick_action(&self.action_names(&node).await) else {
                return false;
            };
            let act = async {
                self.proxy(&node, "Action")
                    .await?
                    .call::<_, _, bool>("DoAction", &(which as i32))
                    .await
            };
            if self.abort.check().is_err() {
                return false;
            }
            match in_time(CALL_LIMIT, act).await {
                Some(answer) => answer.unwrap_or(false),
                // An app that opens a dialog may answer only once it closes.
                None => true,
            }
        })
    }

    pub fn focus(&mut self, handle: &Handle) -> bool {
        wait(async {
            let Some(node) = Node::from_handle(handle, self.connection) else {
                return false;
            };
            if self.abort.check().is_err() {
                return false;
            }
            self.call::<bool>(&node, "Component", "GrabFocus")
                .await
                .unwrap_or(false)
        })
    }

    /// The first selection of a field: where it starts and ends.
    pub fn selection(&mut self, handle: &Handle) -> Result<Option<(i32, i32)>, String> {
        self.unheard.set(false);
        let found = wait(async {
            let node = Node::from_handle(handle, self.connection)?;
            let count: i32 = self.call(&node, "Text", "GetNSelections").await?;
            if count < 1 {
                return None;
            }
            let (start, end) = self
                .call_with::<_, (i32, i32)>(&node, "Text", "GetSelection", &0i32)
                .await?;
            (start < end).then_some((start, end))
        });
        if self.unheard.get() {
            return Err("stale_target: the app does not answer".into());
        }
        Ok(found)
    }

    /// Insert at the cursor of a field, or instead of what is `selected`, as
    /// typing would.
    pub fn insert(
        &mut self,
        handle: &Handle,
        text: &str,
        selected: Option<(i32, i32)>,
    ) -> Inserted {
        wait(async {
            let Some(node) = Node::from_handle(handle, self.connection) else {
                return Inserted::Refused;
            };
            if !self.states(&node).await.has(States::EDITABLE) {
                return Inserted::Refused;
            }
            if let Some(range) = selected {
                if self.abort.check().is_err() {
                    return Inserted::Refused;
                }
                self.unheard.set(false);
                let gone: Option<bool> = self
                    .call_with(&node, "EditableText", "DeleteText", &range)
                    .await;
                match gone {
                    Some(true) => {}
                    _ if self.unheard.get() => return Inserted::Unknown,
                    // Typing on the keyboard replaces it.
                    _ => return Inserted::Refused,
                }
            }
            let caret = async {
                let proxy = self.proxy(&node, "Text").await?;
                proxy.get_property::<i32>("CaretOffset").await
            };
            let caret = match selected {
                Some((start, _)) => start,
                None => {
                    self.unheard.set(false);
                    let caret = self.heard(caret).await.unwrap_or(0).max(0);
                    if self.unheard.get() {
                        return Inserted::Unknown;
                    }
                    caret
                }
            };
            let length = text.chars().count() as i32;
            if self.abort.check().is_err() {
                return Inserted::Refused;
            }
            self.unheard.set(false);
            let inserted: Option<bool> = self
                .call_with(&node, "EditableText", "InsertText", &(caret, text, length))
                .await;
            if inserted == Some(true) && self.abort.check().is_ok() {
                // GTK 4 leaves the cursor in front of what was inserted.
                self.call_with::<_, bool>(&node, "Text", "SetCaretOffset", &(caret + length))
                    .await;
            }
            match inserted {
                Some(true) => Inserted::Done,
                None if self.unheard.get() => Inserted::Unknown,
                _ => Inserted::Refused,
            }
        })
    }

    /// The field with the keyboard focus inside a window.
    pub fn focused_field(&mut self, window: &Window) -> Option<Handle> {
        let found = self.looking(async |access| {
            let frame = access.frame(window).await?;
            let top = frame.node.clone();
            let seen = access.walk(top, window.process.pid, None).await;
            let typed = |s: &&Seen| s.states.has(States::FOCUSED) && s.states.has(States::EDITABLE);
            let field = seen.iter().rev().find(typed);
            Ok(field.map(|s| s.node.handle(access.connection, &frame.node)))
        });
        found.ok().flatten()
    }

    /// What has the keyboard focus inside a window.
    pub fn focused(&mut self, window: &Window) -> Result<Option<Element>, String> {
        let pid = window.process.pid;
        self.looking_closely(async |access| {
            let Some(frame) = access.find_frame(window).await.transpose()? else {
                return Ok(None);
            };
            let seen = access.walk(frame.node.clone(), pid, None).await;
            let focused =
                |s: &&Seen| s.states.has(States::FOCUSED) && role(s.role_number) != "window";
            if let Some(one) = seen.iter().rev().find(focused) {
                return Ok(Some(access.describe(one, pid, &frame).await));
            }
            if access.cut_short.get() || access.active != Some(window.id) {
                return Err("focus_unknown".into());
            }
            Ok(None)
        })
    }

    /// Is this a field where Enter starts a new line?
    pub fn takes_lines(&mut self, handle: &Handle) -> bool {
        wait(async {
            let Some(node) = Node::from_handle(handle, self.connection) else {
                return false;
            };
            self.states(&node).await.has(States::MULTI_LINE)
        })
    }

    pub fn can_focus(&mut self, handle: &Handle) -> bool {
        wait(async {
            let Some(node) = Node::from_handle(handle, self.connection) else {
                return false;
            };
            self.states(&node).await.has(States::FOCUSABLE)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Inserted {
    Done,
    /// Not there, so it can be typed instead.
    Refused,
    /// The app did not say, so typing might write it twice.
    Unknown,
}

const PRESSES: [&str; 9] = [
    "click",
    "press",
    "activate",
    "jump",
    "toggle",
    "open",
    "select",
    "check",
    "do default",
];

fn exact_press(names: &[String]) -> Option<usize> {
    PRESSES
        .iter()
        .find_map(|p| names.iter().position(|n| n.eq_ignore_ascii_case(p)))
}

/// Apps name their actions freely. Anything that is not a plain press (a
/// context menu, expanding) is picked only when nothing else is offered.
fn pick_action(names: &[String]) -> Option<usize> {
    let close = |n: &String, p: &&str| {
        let n = n.to_lowercase();
        n.contains(*p) && !n.contains("menu")
    };
    exact_press(names)
        .or_else(|| {
            PRESSES
                .iter()
                .find_map(|p| names.iter().position(|n| close(n, p)))
        })
        .or_else(|| (!names.is_empty()).then_some(0))
}

/// Apps build their accessibility tree only while somebody asks for it. This
/// asks for as long as it lives, and puts the setting back afterwards.
pub struct Awake {
    session: Option<Connection>,
}

impl Awake {
    pub fn wake() -> Awake {
        let set = async {
            let session = Connection::session().await.ok()?;
            let was_on = Awake::read(&session).await?;
            if was_on {
                return None;
            }
            Awake::write(&session, true).await?;
            Some(session)
        };
        let session = wait(in_time(SWITCH_LIMIT, set)).flatten();
        Awake { session }
    }

    /// The flag is gone when the accessibility service restarted.
    pub fn again(&mut self) {
        let mut fresh = Awake::wake();
        self.session = fresh.session.take().or(self.session.take());
    }

    async fn properties(session: &Connection) -> Option<Proxy<'static>> {
        Proxy::new(
            session,
            "org.a11y.Bus",
            "/org/a11y/bus",
            "org.freedesktop.DBus.Properties",
        )
        .await
        .ok()
    }

    async fn read(session: &Connection) -> Option<bool> {
        let proxy = Awake::properties(session).await?;
        let value: OwnedValue = proxy
            .call("Get", &("org.a11y.Status", "IsEnabled"))
            .await
            .ok()?;
        bool::try_from(value).ok()
    }

    async fn write(session: &Connection, on: bool) -> Option<()> {
        let proxy = Awake::properties(session).await?;
        let value = zbus::zvariant::Value::from(on);
        proxy
            .call::<_, _, ()>("Set", &("org.a11y.Status", "IsEnabled", value))
            .await
            .ok()
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            wait(in_time(SWITCH_LIMIT, Awake::write(&session, false)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(names: &[&str]) -> Option<usize> {
        pick_action(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn picks_the_plain_press() {
        assert_eq!(pick(&["showContextMenu", "Press"]), Some(1));
        assert_eq!(
            pick(&["menu.popup", "clipboard.paste", "activate"]),
            Some(2)
        );
        assert_eq!(pick(&["click ancestor", "jump"]), Some(1));
        assert_eq!(pick(&["expand or contract"]), Some(0));
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn handles_survive_the_round_trip() {
        let path = ObjectPath::try_from("/org/a11y/atspi/accessible/12")
            .unwrap()
            .into();
        let node = Node {
            bus: ":1.7".into(),
            path,
        };
        let handle = node.handle(4, &node);
        assert_eq!(Node::from_handle(&handle, 5), None, "the bus restarted");
        assert_eq!(Node::from_handle(&handle, 4), Some(node));
        assert_eq!(Node::from_handle(&Handle("nonsense".into()), 4), None);
    }
}
