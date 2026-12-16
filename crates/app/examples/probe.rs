//! Try one desktop ability at a time: `probe windows`, `probe press TITLE NAME`...

use std::time::Instant;

use freefall::linux::desktop::Linux;
use freefall::linux::monitor::Hands;
use freefall_core::abort::Abort;
use freefall_core::desktop::*;
use freefall_core::lines::parse;
use freefall_core::plan::{Mapping, plan};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut d = Linux::connect(Abort::default())?;
    let windows = d.windows();
    let find = |title: &str| {
        windows
            .iter()
            .find(|w| w.title.contains(title))
            .cloned()
            .ok_or(format!("no window {title}"))
    };
    let started = Instant::now();
    match args.as_slice() {
        ["windows"] => {
            for w in &windows {
                println!(
                    "{:?} {:?} pid {} {:?} visible {}",
                    w.app, w.title, w.process.pid, w.rect, w.visible
                );
            }
            println!(
                "active {:?} pointer {:?} displays {:?}",
                d.active(),
                d.pointer(),
                d.displays()
            );
        }
        ["shot", file] => {
            let display = d.displays()[0].id;
            let f = d.capture_display(display)?;
            println!("{:?} {} bytes", f.size, f.jpeg.len());
            std::fs::write(file, f.jpeg).map_err(|e| e.to_string())?;
        }
        ["shot", file, title] => {
            let w = find(title)?;
            let f = d.capture_windows(std::slice::from_ref(&w), w.rect)?;
            println!("{:?} {} bytes", f.size, f.jpeg.len());
            std::fs::write(file, f.jpeg).map_err(|e| e.to_string())?;
        }
        ["elements", title] => {
            let w = find(title)?;
            for e in d.elements(&w)? {
                let r = Rect {
                    x: e.rect.x - w.rect.x,
                    y: e.rect.y - w.rect.y,
                    ..e.rect
                };
                println!(
                    "{:9} {:?} {:?} value {:?} on {} secret {} at {r:?}",
                    e.role, e.name, e.description, e.value, e.enabled, e.secret
                );
            }
        }
        ["press" | "focus" | "insert", title, name, rest @ ..] => {
            let w = find(title)?;
            let e = d
                .elements(&w)?
                .into_iter()
                .find(|e| e.name == *name || e.description == *name || e.role == *name);
            let action = match args[0] {
                "press" => ElementAction::Press,
                "focus" => ElementAction::Focus,
                _ => ElementAction::Insert(rest.join(" ")),
            };
            println!("{:?}", d.act(&w, &e.ok_or("no such element")?, &action));
        }
        ["at", title, x, y] => {
            let w = find(title)?;
            let (x, y): (f64, f64) = (x.parse().unwrap(), y.parse().unwrap());
            println!("{:?}", d.element_at(&w, w.rect.x + x, w.rect.y + y)?);
        }
        ["type", title, text] => println!("{:?}", d.type_in(&find(title)?, text)),
        ["keys", title, combo] => {
            let keys: Vec<String> = combo.split('+').map(String::from).collect();
            println!("{:?}", d.press_in(&find(title)?, &keys, 1));
        }
        ["open" | "launch", name] => println!("{:?}", d.open(name, args[0] == "open")),
        ["drive", lines @ ..] => {
            d.drive(Some(Hands::default()));
            let display = d.displays()[0].clone();
            let region = Rect {
                x: display.origin[0],
                y: display.origin[1],
                w: display.width_pt,
                h: display.height_pt,
            };
            let map = Mapping {
                region,
                size: [region.w as u32, region.h as u32],
                windows: None,
                on_screen: vec![],
            };
            for line in lines {
                println!(
                    "{line}: {:?} held {:?}",
                    d.post(&plan(&parse(line)?, &map)?, &Guard::default()),
                    d.held()
                );
            }
            println!("pointer {:?} released {:?}", d.pointer(), d.release_all());
        }
        _ => {
            return Err(
                "probe windows|shot|elements|press|focus|insert|at|type|keys|open|launch|drive"
                    .into(),
            );
        }
    }
    eprintln!("took {:?}", started.elapsed());
    Ok(())
}
