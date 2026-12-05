//! The maintained Tauri updater against a localhost fixture: a throwaway minisign key, a valid
//! signature, a tampered artifact and a manifest that lies about the signed version. Nothing is
//! installed; `download` verifies exactly as the app does before `install`.

use std::io::{Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use base64::Engine;
use serde_json::json;
use tauri_plugin_updater::{Update, UpdaterExt};

const VERSION: &str = "0.2.0";

fn app() -> tauri::App<tauri::test::MockRuntime> {
    tauri::test::mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(tauri::generate_context!("tests/fixtures/tauri.conf.json"))
        .expect("the updater test app builds")
}

fn signed(version: &str, bytes: &[u8]) -> (String, String) {
    let keypair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let trusted = format!("timestamp:0\tfile:artifact.bin\tversion:{version}");
    let signature = minisign::sign(
        Some(&keypair.pk),
        &keypair.sk,
        Cursor::new(bytes),
        Some(&trusted),
        Some("Freehand updater fixture"),
    )
    .unwrap();
    let encoder = base64::engine::general_purpose::STANDARD;
    let public_key = encoder.encode(keypair.pk.to_box().unwrap().into_string());
    let signature = encoder.encode(signature.to_string());
    (public_key, signature)
}

fn serve(artifact: Vec<u8>, version: &str, signature: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let manifest = serde_json::to_vec(&json!({
        "version": version,
        "platforms": {
            "test-target": {
                "url": format!("http://{address}/artifact"),
                "signature": signature,
            }
        }
    }))
    .unwrap();
    thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = Vec::new();
            let mut block = [0_u8; 2048];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut block) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&block[..read]),
                }
            }
            let path = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or_default()
                .to_owned();
            let body = if path.starts_with("/artifact") {
                &artifact
            } else {
                &manifest
            };
            write_http(&mut stream, body);
        }
    });
    format!("http://{address}/latest.json")
}

fn write_http(stream: &mut TcpStream, body: &[u8]) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(body);
}

async fn check(
    app: &tauri::App<tauri::test::MockRuntime>,
    address: &str,
    public_key: &str,
) -> Update {
    let updater = app
        .handle()
        .updater_builder()
        .endpoints(vec![address.parse().unwrap()])
        .unwrap()
        .target("test-target")
        .pubkey(public_key)
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    updater.check().await.unwrap().unwrap()
}

#[tokio::test]
async fn a_valid_signature_downloads_and_a_tampered_artifact_does_not() {
    let artifact = b"the signed updater package".to_vec();
    let (public_key, signature) = signed(VERSION, &artifact);
    let app = app();
    let address = serve(artifact.clone(), VERSION, &signature);
    let update = check(&app, &address, &public_key).await;
    assert_eq!(update.version, VERSION);
    assert_eq!(update.download(|_, _| {}, || {}).await.unwrap(), artifact);

    let tampered = b"the signed updater packagf".to_vec();
    let address = serve(tampered, VERSION, &signature);
    let update = check(&app, &address, &public_key).await;
    assert!(update.download(|_, _| {}, || {}).await.is_err());
}

#[tokio::test]
async fn a_manifest_that_lies_about_the_signed_version_is_rejected() {
    let artifact = b"the signed updater package".to_vec();
    let (public_key, signature) = signed(VERSION, &artifact);
    let app = app();
    let address = serve(artifact, "0.3.0", &signature);
    let update = check(&app, &address, &public_key).await;
    let error = update.download(|_, _| {}, || {}).await.unwrap_err();
    assert!(
        error
            .to_string()
            .to_lowercase()
            .contains("signed for version"),
        "{error}"
    );
}
