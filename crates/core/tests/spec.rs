//! The Rust wire types against `protocol/freefall-protocol.v1.json`.

use std::collections::BTreeSet;

use freefall_core::lines;
use freefall_core::media::HEADER_BYTES;
use freefall_core::protocol::*;
use serde_json::{Value, json};

fn spec() -> Value {
    serde_json::from_str(include_str!("../../../protocol/freefall-protocol.v1.json")).unwrap()
}

fn events(spec: &Value, direction: &str) -> BTreeSet<String> {
    let defs = spec["$defs"].as_object().unwrap().values();
    defs.filter(|d| d["x-direction"] == direction)
        .flat_map(|d| d["x-events"].as_array().into_iter().flatten())
        .map(|e| e.as_str().unwrap().to_string())
        .collect()
}

fn fits(spec: &Value, def: &str, payload: &impl serde::Serialize) {
    let sent = serde_json::to_value(payload).unwrap();
    let schema = &spec["$defs"][def];
    let known: BTreeSet<&str> = schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let keys: BTreeSet<&str> = sent
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert!(
        keys.is_subset(&known),
        "{def}: {:?} not in the spec",
        keys.difference(&known).collect::<Vec<_>>()
    );
    for required in schema["required"].as_array().into_iter().flatten() {
        assert!(
            keys.contains(required.as_str().unwrap()),
            "{def}: missing {required}"
        );
    }
}

#[test]
fn same_events_modes_and_header() {
    let s = spec();
    let names = |events: &[&str]| {
        events
            .iter()
            .map(|e| e.to_string())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(names(&CLIENT_TO_BRAIN), events(&s, "client-to-brain"));
    assert_eq!(names(&BRAIN_TO_CLIENT), events(&s, "brain-to-client"));
    assert_eq!(s["x-media"]["header_bytes"], json!(HEADER_BYTES));
    assert_eq!(s["x-default-mode"], json!(Mode::default().as_str()));
    let modes: BTreeSet<&str> = s["x-modes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    assert_eq!(modes, Mode::ALL.iter().map(|m| m.as_str()).collect());
    assert_eq!(s["x-endpoint"]["path"], json!(SESSION_PATH));
    assert_eq!(s["x-capabilities"], json!([AX_ELEMENTS_CAPABILITY]));
}

#[test]
fn everything_the_app_sends_fits_the_spec() {
    let s = spec();
    let display = DisplayInfo {
        id: 1,
        width_pt: 1280.0,
        height_pt: 800.0,
        scale: 1.0,
        origin: [0.0, 0.0],
    };
    fits(&s, "Display", &display);
    fits(
        &s,
        "SessionCreate",
        &SessionCreate {
            client: "freefall-linux/0.1".into(),
            displays: vec![display],
            modes: vec![Mode::Background],
            mode: Mode::Background,
            input_backend: "hyprland".into(),
            target_app: Some("Fixture".into()),
            capabilities: vec![AX_ELEMENTS_CAPABILITY.into()],
            drive_consent: false,
            capture: "app",
            confirmations: true,
        },
    );
    let before = [Exchange {
        user: "add Ada".into(),
        did: String::new(),
        noted: "Ada: ada@example.com".into(),
        answer: "Added Ada.".into(),
        ok: true,
    }];
    for conversation in [&before[..], &[]] {
        let text = "and Bob";
        fits(
            &s,
            "InputTextAppend",
            &InputTextAppend { text, conversation },
        );
    }
    fits(
        &s,
        "FrameMeta",
        &FrameMeta {
            seq: 1,
            width: 2,
            height: 3,
            display: 1,
            scale: 1.0,
            region: [0.0; 4],
            windows: Some(1),
        },
    );
    let result = CommandResult {
        cmd_id: "c".into(),
        ok: false,
        at: 1.0,
        error: Some("x".into()),
        observed: Some(json!({})),
    };
    fits(&s, "CommandResult", &result);
    fits(
        &s,
        "CommandResults",
        &CommandResults {
            results: vec![result],
        },
    );
    fits(
        &s,
        "InputNack",
        &InputNack {
            scope: NackScope::UserInput,
            cmd_ids: vec![],
            released: vec![],
        },
    );
    fits(
        &s,
        "ConfirmReply",
        &ConfirmReply {
            confirm_id: "c".into(),
            approved: false,
        },
    );
    fits(
        &s,
        "ClientState",
        &ClientState {
            held: vec![],
            frontmost_app: None,
            pointer: Some(Point { x: 1.0, y: 2.0 }),
            drive_consent: false,
            workspaces: Some("1 (shown): Notes".into()),
        },
    );
    let element = AxElement {
        n: Some(1),
        title: Some("Go".into()),
        label: Some("x".into()),
        value: Some("x".into()),
        enabled: Some(false),
        ..Default::default()
    };
    fits(&s, "AXElement", &element);
    fits(
        &s,
        "AXElements",
        &AxElements {
            table: "t1".into(),
            frame_seq: 1,
            frame: [10, 10],
            elements: Some(vec![element]),
            truncated: Some(true),
            unchanged: Some(true),
        },
    );
}

#[test]
fn every_brain_example_parses() {
    let s = spec();
    let mut parsed = 0;
    for (name, def) in s["$defs"].as_object().unwrap() {
        if def["x-direction"] != "brain-to-client" {
            continue;
        }
        for kind in def["x-events"].as_array().into_iter().flatten() {
            for example in def["examples"].as_array().into_iter().flatten() {
                let text =
                    json!({"type": kind, "id": "e", "session": "s", "ts": 1.0, "data": example})
                        .to_string();
                let event =
                    BrainEvent::parse(&text).unwrap_or_else(|e| panic!("{name} {kind}: {e}"));
                if let BrainEvent::Commands(c) = event {
                    for c in c.cmds {
                        lines::parse(&c.line).unwrap_or_else(|e| panic!("{}: {e}", c.line));
                    }
                }
                parsed += 1;
            }
        }
    }
    assert!(parsed >= 9, "{parsed}");
}
