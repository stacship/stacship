//! StacShip with two more addresses, to measure what sign-ins and file storage cost a server.
//! `scripts/measure-sign-in.sh` runs it.

use std::process::ExitCode;
use std::sync::LazyLock;
use std::time::Duration;

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Argon2, Block};
use laravel::prelude::*;
use laravel::storage;
use laravel::storage::aws_sdk_s3::presigning::PresigningConfig;
use memmap2::MmapMut;
use serde_json::Value;
use tokio::sync::Semaphore;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

static HASHES_AT_ONCE: LazyLock<Semaphore> = LazyLock::new(|| {
    let at_once = std::env::var("HASHES_AT_ONCE")
        .ok()
        .and_then(|number| number.parse().ok());
    Semaphore::new(at_once.unwrap_or(2))
});
static HASH: LazyLock<String> = LazyLock::new(|| {
    Argon2::default()
        .hash_password(b"the right password")
        .expect("the defaults are valid")
        .to_string()
});

async fn sign_in(request: Request) -> laravel::Result<String> {
    let body: Value = request.json()?;
    let password = body["password"].as_str().unwrap_or_default().to_owned();
    let _permit = HASHES_AT_ONCE.acquire().await?;
    let right = tokio::task::spawn_blocking(move || {
        if std::env::var_os("OWN_MEMORY").is_some() {
            return verify_with_own_memory(password.as_bytes());
        }
        let hash = PasswordHash::new(&HASH).expect("made above");
        Argon2::default().verify_password(password.as_bytes(), &hash).is_ok()
    })
    .await?;

    Ok(right.to_string())
}

/// The same work, in pages that go back to the system right after it. Allocators keep large blocks for later.
fn verify_with_own_memory(password: &[u8]) -> bool {
    let argon = Argon2::default();
    let blocks = argon.params().block_count();
    let mut out = [0; 32];
    let mut pages = MmapMut::map_anon(blocks * size_of::<Block>()).expect("19 MB");
    // SAFETY: a block is only numbers, so zeroed pages are valid ones, and pages are aligned for more than a block.
    let (before, memory, after) = unsafe { pages.align_to_mut::<Block>() };
    assert!(before.is_empty() && after.is_empty() && memory.len() == blocks);

    argon
        .hash_password_into_with_memory(password, b"a salt for proofs", &mut out, memory)
        .is_ok()
}

/// Sign an upload, then write a file and ask the storage about it.
async fn upload() -> laravel::Result<String> {
    let bucket = storage::disk("s3")?.s3_bucket().await?;
    let signed = bucket
        .client
        .put_object()
        .bucket(&bucket.bucket)
        .key("proof/measure")
        .content_length(5)
        .presigned(PresigningConfig::expires_in(Duration::from_secs(600))?)
        .await?;
    let file = bucket.client.put_object().bucket(&bucket.bucket).key("proof/measure");
    file.body(b"right".to_vec().into()).send().await?;
    let there = bucket
        .client
        .head_object()
        .bucket(&bucket.bucket)
        .key("proof/measure")
        .send()
        .await?;

    Ok(format!(
        "{} signed, {} bytes there",
        signed.method(),
        there.content_length().unwrap_or_default()
    ))
}

fn main() -> ExitCode {
    app::configure()
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/proof/sign-in", sign_in);
                route.get("/proof/upload", upload);
            });
        })
        .run()
}
