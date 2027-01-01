//! What signed uploads can promise, against a real S3 server. They need one:
//! `scripts/dev-storage.sh start`, then
//! `env $(scripts/dev-storage.sh env) cargo test -p app --test storage_proof -- --ignored`.

use std::time::Duration;

use laravel::http::client::reqwest::{Client, Method, RequestBuilder};
use laravel::storage::aws_sdk_s3::presigning::{PresignedRequest, PresigningConfig};
use laravel::storage::aws_sdk_s3::types::{CorsConfiguration, CorsRule};
use laravel::storage::{self, S3Bucket};
use laravel::testing::prelude::*;

const SIZE: i64 = 5;

async fn bucket() -> S3Bucket {
    storage::disk("s3").unwrap().s3_bucket().await.unwrap()
}

fn unique(name: &str) -> String {
    format!("proof/{}/{name}", laravel::str::random(12))
}

async fn sign(bucket: &S3Bucket, key: &str, seconds: u64) -> PresignedRequest {
    bucket
        .client
        .put_object()
        .bucket(&bucket.bucket)
        .key(key)
        .content_length(SIZE)
        .content_type("image/png")
        .presigned(PresigningConfig::expires_in(Duration::from_secs(seconds)).unwrap())
        .await
        .unwrap()
}

/// The request as an app would send it, without the headers named in `without`.
fn upload(signed: &PresignedRequest, body: &'static str, without: &[&str]) -> RequestBuilder {
    upload_to(signed.uri(), signed, body, without)
}

fn upload_to(address: &str, signed: &PresignedRequest, body: &'static str, without: &[&str]) -> RequestBuilder {
    let mut request = Client::new().put(address).body(body);
    for (name, value) in signed.headers() {
        // The client counts the body itself, like a browser...
        if name != "content-length" && !without.contains(&name) {
            request = request.header(name, value);
        }
    }

    request
}

async fn status(request: RequestBuilder) -> u16 {
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    println!(
        "{status} {}",
        response.text().await.unwrap().chars().take(200).collect::<String>()
    );

    status
}

async fn size(bucket: &S3Bucket, key: &str) -> Option<i64> {
    let head = bucket.client.head_object().bucket(&bucket.bucket).key(key).send().await;

    head.ok().and_then(|head| head.content_length())
}

#[laravel::test]
#[ignore = "needs an S3 server"]
async fn an_upload_has_the_signed_size_and_type_and_cannot_change_the_file_later(
    _app: Application,
) -> laravel::Result<()> {
    let bucket = bucket().await;
    let key = unique("a.png");
    let signed = sign(&bucket, &key, 60).await;
    let names: Vec<_> = signed.headers().map(|(name, _)| name.to_owned()).collect();
    println!(
        "signed headers: {names:?}\n{}",
        signed.uri().split("X-Amz-Credential").next().unwrap()
    );

    for (body, without) in [
        ("larger than signed", &[][..]),
        ("tiny", &[]),
        ("right", &["content-type"]),
    ] {
        let refused = status(upload(&signed, body, without)).await;
        assert!([400, 403].contains(&refused), "{refused}: {body} without {without:?}");
        assert_eq!(size(&bucket, &key).await, None);
    }
    let wrong_type = upload(&signed, "right", &["content-type"]).header("content-type", "text/html");
    assert_eq!(status(wrong_type).await, 403);
    let elsewhere = signed.uri().replace("a.png", "b.png");
    assert_eq!(status(upload_to(&elsewhere, &signed, "right", &[])).await, 403);

    assert_eq!(status(upload(&signed, "right", &[])).await, 200);
    assert_eq!(size(&bucket, &key).await, Some(SIZE));
    // Garage ignores `If-None-Match` here, so the address can replace the file until it expires. That's why a file
    // moves once its upload is reported: no address was ever signed for its final place...
    let place = unique("final.png");
    let source = format!("{}/{key}", bucket.bucket);
    let client = &bucket.client;
    client
        .copy_object()
        .bucket(&bucket.bucket)
        .key(&place)
        .copy_source(source)
        .send()
        .await
        .unwrap();
    client
        .delete_object()
        .bucket(&bucket.bucket)
        .key(&key)
        .send()
        .await
        .unwrap();
    assert_eq!(status(upload(&signed, "other", &[])).await, 200);
    let file = client
        .get_object()
        .bucket(&bucket.bucket)
        .key(&place)
        .send()
        .await
        .unwrap();
    assert_eq!(file.content_type(), Some("image/png"));
    assert_eq!(file.body.collect().await.unwrap().into_bytes(), "right");

    // Nobody reads it without a signature...
    let plain = signed.uri().split('?').next().unwrap();
    assert_eq!(status(Client::new().get(plain)).await, 403);

    let late = sign(&bucket, &unique("late.png"), 1).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_ne!(status(upload(&late, "right", &[])).await, 200);

    Ok(())
}

/// A body that doesn't say its size could otherwise be any size.
#[laravel::test]
#[ignore = "needs an S3 server"]
async fn an_upload_that_hides_its_size_is_refused(_app: Application) -> laravel::Result<()> {
    let bucket = bucket().await;
    let key = unique("hidden.png");
    let signed = sign(&bucket, &key, 60).await;
    let pieces = futures_util::stream::iter((0..100).map(|_| Ok::<_, std::io::Error>("much more than signed")));
    let body = laravel::http::client::reqwest::Body::wrap_stream(pieces);
    let request = upload(&signed, "", &[]).body(body);
    // It either answers with an error, or hangs up before it has everything...
    if let Ok(response) = request.send().await {
        assert_eq!(response.status().as_u16(), 400);
    }
    assert_eq!(size(&bucket, &key).await, None);

    Ok(())
}

/// Prints an address for trying it in a real browser.
#[laravel::test]
#[ignore = "needs an S3 server"]
async fn browsers_may_upload_from_any_website(_app: Application) -> laravel::Result<()> {
    let bucket = bucket().await;
    let rule = CorsRule::builder()
        .allowed_origins("*")
        .allowed_methods("GET")
        .allowed_methods("PUT")
        .allowed_headers("*")
        .max_age_seconds(3600)
        .build()?;
    bucket
        .client
        .put_bucket_cors()
        .bucket(&bucket.bucket)
        .cors_configuration(CorsConfiguration::builder().cors_rules(rule).build()?)
        .send()
        .await
        .unwrap();
    let signed = sign(&bucket, &unique("browser.png"), 600).await;
    let answer = Client::new()
        .request(Method::OPTIONS, signed.uri())
        .header("origin", "https://app.example.com")
        .header("access-control-request-method", "PUT")
        .header("access-control-request-headers", "content-type")
        .send()
        .await
        .unwrap();
    println!("{} {:?}", answer.status(), answer.headers());
    assert!(answer.status().is_success());
    assert!(answer.headers().contains_key("access-control-allow-origin"));
    if let Ok(path) = std::env::var("BROWSER_ADDRESS") {
        std::fs::write(path, signed.uri())?;
    }

    Ok(())
}
