//! Many people who watch, and what they notice.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::future::join_all;
use laravel::console::{Console, clap};
use laravel::http::client::reqwest::Client;
use serde_json::json;
use tokio::sync::{Barrier, mpsc};

use crate::changes::ms;

#[derive(clap::Parser)]
#[command(name = "proof:watch")]
pub struct Watch {
    address: String,
    #[arg(long, default_value_t = 200)]
    people: usize,
    #[arg(long, default_value_t = 60)]
    messages: usize,
}

struct Got {
    person: usize,
    text: String,
    at: Instant,
}

/// Read a person's stream until the server ends it.
async fn listen(client: Client, address: String, person: usize, ready: Arc<Barrier>, got: mpsc::UnboundedSender<Got>) {
    let answer = client
        .get(format!("{address}/api/proof/live/user-{person}"))
        .send()
        .await
        .expect("a stream");
    assert_eq!(answer.status().as_u16(), 200);
    let mut stream = answer.bytes_stream();
    let mut buffer = String::new();
    let mut is_ready = false;
    while let Some(Ok(piece)) = stream.next().await {
        buffer.push_str(&String::from_utf8_lossy(&piece));
        while let Some(end) = buffer.find("\n\n") {
            let event: String = buffer.drain(..end + 2).collect();
            if !is_ready && event.starts_with("event: rows") {
                is_ready = true;
                ready.wait().await;
            } else if event.starts_with("event: row") || event.starts_with("event: gone") {
                let _ = got.send(Got {
                    person,
                    text: event,
                    at: Instant::now(),
                });
            }
        }
    }
}

fn describe(times: &mut [Duration]) -> String {
    times.sort_unstable();

    format!(
        "{} ms, 95% under {} ms, at most {} ms",
        ms(times[times.len() / 2]),
        ms(times[times.len() * 95 / 100]),
        ms(times[times.len() - 1])
    )
}

/// How long ordinary requests take, one after the other.
async fn requests(client: &Client, address: &str, count: usize) -> Vec<Duration> {
    let mut times = Vec::new();
    for _ in 0..count {
        let start = Instant::now();
        let answer = client
            .get(format!("{address}/api/proof/plain/user-1"))
            .send()
            .await
            .expect("an answer");
        assert_eq!(answer.status().as_u16(), 200);
        times.push(start.elapsed());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    times
}

#[laravel::console::command]
impl Watch {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let client = Client::new();
        let mut before = requests(&client, &self.address, 100).await;
        let ready = Arc::new(Barrier::new(self.people + 1));
        let (sender, mut got) = mpsc::unbounded_channel();
        // Not all in one moment, which no app does...
        let mut streams = Vec::new();
        for person in 0..self.people {
            streams.push(tokio::spawn(listen(
                client.clone(),
                self.address.clone(),
                person,
                Arc::clone(&ready),
                sender.clone(),
            )));
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        tokio::time::timeout(Duration::from_secs(60), ready.wait())
            .await
            .expect("everyone is connected");
        console.line(format!("{} people watch", self.people));

        // About 10 messages a second, each for one person...
        let sending = async {
            let mut sent = Vec::new();
            for number in 0..self.messages {
                let person = number * 7 % self.people;
                let (text, at) = (format!("message {number}."), Instant::now());
                let answer = client
                    .post(format!("{}/api/proof/messages/user-{person}", self.address))
                    .header("Content-Type", "application/json")
                    .body(json!({ "body": text }).to_string())
                    .send()
                    .await
                    .expect("an answer");
                assert_eq!(answer.status().as_u16(), 200);
                sent.push((person, text, at));
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;

            sent
        };
        let (sent, mut during) = tokio::join!(sending, requests(&client, &self.address, 250));
        for stream in &streams {
            stream.abort();
        }
        join_all(streams).await;
        drop(sender);

        let mut arrived = Vec::new();
        while let Some(got) = got.recv().await {
            arrived.push(got);
        }
        let mut waits = Vec::new();
        for (person, text, at) in &sent {
            let matching: Vec<_> = arrived.iter().filter(|got| got.text.contains(text)).collect();
            assert_eq!(matching.len(), 1, "`{text}` must arrive once");
            assert_eq!(matching[0].person, *person, "only its owner may see `{text}`");
            waits.push(matching[0].at - *at);
        }
        assert_eq!(arrived.len(), sent.len(), "nobody may get anything else");
        console.line(format!("a change arrives after {}", describe(&mut waits)));
        console.line(format!("ordinary requests before: {}", describe(&mut before)));
        console.line(format!("ordinary requests meanwhile: {}", describe(&mut during)));

        Ok(())
    }
}
