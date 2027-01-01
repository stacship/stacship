//! Run `scripts/build-example-agent.sh` first.

use std::sync::LazyLock;

use serde_json::{Value, json};
use stacship_runtime::protocol::{Answer, Begin, Call, Poll, Request};
use stacship_runtime::{Error, Instance, Limits, Package, Runtime};

static AGENTS: LazyLock<Package> = LazyLock::new(|| {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm"
    );
    let wasm = std::fs::read(path).expect("run scripts/build-example-agent.sh first");
    Runtime::new().unwrap().load(&wasm).unwrap()
});

fn start(mode: &str) -> Instance {
    AGENTS
        .start("proof", &json!({ "mode": mode }), Limits::default())
        .unwrap()
}

fn next(instance: &mut Instance) -> Request {
    match instance.poll().unwrap() {
        Poll::Pending { mut requests } if requests.len() == 1 => requests.remove(0),
        other => panic!("expected one request, got {other:?}"),
    }
}

fn answer(instance: &mut Instance, id: u64, value: impl serde::Serialize) {
    let result = Ok(serde_json::to_value(value).unwrap());
    instance.resolve(&Answer { id, result }).unwrap();
}

#[test]
fn a_step_runs_once_and_a_recorded_step_is_skipped() {
    let mut instance = start("steps");

    let begin = next(&mut instance);
    assert_eq!(begin.call, Call::BeginStep { name: "one".into() });
    answer(&mut instance, begin.id, Begin::Recorded { output: json!(1) });

    let begin = next(&mut instance);
    assert_eq!(begin.call, Call::BeginStep { name: "two".into() });
    answer(&mut instance, begin.id, Begin::Run);

    let effect = next(&mut instance);
    assert!(matches!(&effect.call, Call::Function { name, .. } if name == "proof.effect"));
    answer(&mut instance, effect.id, 2);

    let end = next(&mut instance);
    assert_eq!(end.call, Call::EndStep { result: Ok(json!(2)) });
    answer(&mut instance, end.id, Value::Null);

    let begin = next(&mut instance);
    answer(&mut instance, begin.id, Begin::Recorded { output: json!(3) });
    assert_eq!(
        instance.poll().unwrap(),
        Poll::Done {
            output: json!([1, 2, 3])
        }
    );
}

#[test]
fn an_endless_loop_is_stopped_and_others_keep_running() {
    let mut other = start("steps");
    assert!(matches!(start("loop").poll(), Err(Error::OutOfFuel)));
    assert!(matches!(next(&mut other).call, Call::BeginStep { .. }));
}

#[test]
fn a_memory_hungry_agent_is_stopped_at_its_limit() {
    let mut instance = start("memory");
    assert!(matches!(instance.poll(), Err(Error::OutOfMemory { limit_mb: 64 })));
    assert!(instance.memory_bytes() <= 64 << 20);
}

#[test]
fn a_panic_reports_its_message_and_place() {
    let error = start("panic").poll().unwrap_err().to_string();
    assert!(
        error.contains("the menu has no items") && error.contains("src/lib.rs"),
        "{error}"
    );
}

#[test]
fn an_agent_that_imports_anything_is_refused() {
    // (module (import "wasi" "clock" (func)))
    let bytes = [
        &b"\0asm\x01\0\0\0"[..],
        &[1, 4, 1, 0x60, 0, 0],
        &[
            2, 14, 1, 4, b'w', b'a', b's', b'i', 5, b'c', b'l', b'o', b'c', b'k', 0, 0,
        ],
    ]
    .concat();
    let Err(error) = Runtime::new().unwrap().load(&bytes) else {
        panic!("the module was accepted");
    };
    assert!(error.to_string().contains("wasi.clock"), "{error}");
}

#[test]
fn an_invalid_answer_cannot_break_the_host() {
    let mut instance = start("steps");
    let begin = next(&mut instance);
    answer(&mut instance, begin.id, "not a begin message");
    assert!(matches!(instance.poll().unwrap(), Poll::Failed { .. }));
}

#[test]
fn one_file_holds_many_agents_that_describe_themselves() {
    let mut agents = AGENTS.describe(Limits::default()).unwrap();
    agents.sort_by(|a, b| a.name.cmp(&b.name));

    let [_, librarian, _, _, prices, proof, _] = &agents[..] else {
        panic!("expected seven agents, got {agents:?}");
    };
    assert_eq!((prices.name.as_str(), prices.public), ("price_finder", true));
    assert!(librarian.signed_in && !librarian.public && !prices.signed_in);
    assert_eq!(prices.description, "Adds up what dishes cost.");
    let dishes = &prices.input["properties"]["dishes"];
    assert_eq!(
        (&dishes["type"], &dishes["items"]["type"]),
        (&json!("array"), &json!("string"))
    );
    assert_eq!(dishes["description"], "The names of the dishes.");
    assert_eq!((proof.name.as_str(), proof.public), ("proof", false));
    assert_eq!(proof.description, "Shows one behavior.\n\n`mode` picks which one.");

    let Err(error) = AGENTS.start("menu", &json!({}), Limits::default()) else {
        panic!("an unknown agent started");
    };
    assert!(error.to_string().contains("proof"), "{error}");
}
