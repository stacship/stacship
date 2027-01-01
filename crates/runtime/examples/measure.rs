//! Measure what agents cost: `cargo run --release -p stacship-runtime --example measure`.

use std::process::Command;
use std::time::Instant;

use serde_json::json;
use stacship_runtime::{Limits, Runtime};

fn resident_kb() -> u64 {
    let id = std::process::id().to_string();
    let output = Command::new("ps").args(["-o", "rss=", "-p", &id]).output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().parse().unwrap()
}

fn main() {
    const AGENTS: u64 = 500;
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm"
    );
    let wasm = std::fs::read(path).expect("run scripts/build-example-agent.sh first");
    let empty = resident_kb();

    let clock = Instant::now();
    let runtime = Runtime::new().unwrap();
    let agent = runtime.load(&wasm).unwrap();
    println!("compile once:     {:?}", clock.elapsed());
    let compiled = resident_kb();
    println!("first agent:      {} KB, with the compiler", compiled - empty);
    let more: Vec<_> = (0..20).map(|_| runtime.load(&wasm).unwrap()).collect();
    println!(
        "each more agent:  {} KB",
        (resident_kb() - compiled) / more.len() as u64
    );
    let compiled = resident_kb();

    let mut running = Vec::new();
    let clock = Instant::now();
    for _ in 0..AGENTS {
        let mut instance = agent
            .start("proof", &json!({ "mode": "steps" }), Limits::default())
            .unwrap();
        instance.poll().unwrap();
        running.push(instance);
    }
    println!("start one run:    {:?}", clock.elapsed() / AGENTS as u32);
    println!(
        "one active run:   {} KB ({AGENTS} at once)",
        (resident_kb() - compiled) / AGENTS
    );
    println!("fuel to start:    {} instructions", running[0].fuel_used());

    let clock = Instant::now();
    let error = agent
        .start("proof", &json!({ "mode": "loop" }), Limits::default())
        .unwrap()
        .poll()
        .unwrap_err();
    println!("stop a loop:      {:?} ({error:?})", clock.elapsed());
}
