//! Page assets served by `freehand web`.
//!
//! Every file of the page is read once, at compile time, so the binary hands out the page it was built
//! with: an update on disk cannot pair a new page with an old API before the server restarts. The page
//! loads its packaged Rust renderer before starting the browser scripts.
//!
//! [`router`] mounts these routes beside the business routes; [`crate::web::http::router`] wraps both
//! in the Host/token guard and the response headers, so assets inherit the same boundary as an API
//! call. The WebAssembly module is rebuilt with `scripts/web-wasm.sh` (`wasm-bindgen --target web`
//! through wasm-pack) and committed beside its generated bindings.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::HeaderValue;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::Value;

use crate::web::Hub;
use crate::web::http::PAGE_CSP;

mod model_icons;

const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const SVG: &str = "image/svg+xml";
const WASM: &str = "application/wasm";

/// Only the page that starts the module needs to compile WebAssembly; no other route gains `unsafe-eval`.
const WASM_CSP: &str = "; script-src 'self' 'wasm-unsafe-eval'";

struct Asset {
    path: &'static str,
    mime: &'static str,
    bytes: &'static [u8],
}

/// The page's static assets; Markdown and file icons come from the packaged renderer.
const ASSETS: &[Asset] = &[
    Asset {
        path: "/",
        mime: HTML,
        bytes: include_bytes!("../freehand/web/index.html"),
    },
    Asset {
        path: "/app.css",
        mime: CSS,
        bytes: include_bytes!("../freehand/web/app.css"),
    },
    Asset {
        path: "/app.js",
        mime: JS,
        bytes: include_bytes!("../freehand/web/app.js"),
    },
    Asset {
        path: "/favicon.svg",
        mime: SVG,
        bytes: include_bytes!("../freehand/web/favicon.svg"),
    },
    Asset {
        path: "/file-icons.css",
        mime: CSS,
        bytes: include_bytes!("../freehand/web/file-icons.css"),
    },
    Asset {
        path: "/logo-on-dark.svg",
        mime: SVG,
        bytes: include_bytes!("../freehand/web/logo-on-dark.svg"),
    },
    Asset {
        path: "/logo-on-light.svg",
        mime: SVG,
        bytes: include_bytes!("../freehand/web/logo-on-light.svg"),
    },
    Asset {
        path: "/panels.css",
        mime: CSS,
        bytes: include_bytes!("../freehand/web/panels.css"),
    },
    Asset {
        path: "/panels.js",
        mime: JS,
        bytes: include_bytes!("../freehand/web/panels.js"),
    },
    Asset {
        path: "/splash.svg",
        mime: SVG,
        bytes: include_bytes!("../freehand/web/splash.svg"),
    },
    Asset {
        path: "/native.js",
        mime: JS,
        bytes: include_bytes!("../freehand/web/native.js"),
    },
    Asset {
        path: "/welcome-tagline.svg",
        mime: SVG,
        bytes: include_bytes!("../freehand/web/welcome-tagline.svg"),
    },
    Asset {
        path: "/workbench.css",
        mime: CSS,
        bytes: include_bytes!("../freehand/web/workbench.css"),
    },
    Asset {
        path: "/workbench.js",
        mime: JS,
        bytes: include_bytes!("../freehand/web/workbench.js"),
    },
    Asset {
        path: "/wasm/freehand_web.js",
        mime: JS,
        bytes: include_bytes!("wasm/freehand_web.js"),
    },
    Asset {
        path: "/wasm/freehand_web_bg.wasm",
        mime: WASM,
        bytes: include_bytes!("wasm/freehand_web_bg.wasm"),
    },
    Asset {
        path: "/wasm/loader.js",
        mime: JS,
        bytes: include_bytes!("wasm/loader.js"),
    },
];

/// The static routes, ready to mount beside business routes on the guarded server.
pub fn router() -> Router<Arc<Hub>> {
    let mut router = model_icons::router();
    for asset in ASSETS {
        router = router.route(asset.path, get(serve));
    }
    router
}

async fn serve(request: Request<Body>) -> Response {
    let Some(asset) = ASSETS
        .iter()
        .find(|asset| asset.path == request.uri().path())
    else {
        return (StatusCode::NOT_FOUND, "Not found.\n").into_response();
    };
    if asset.path == "/" {
        return page(asset);
    }
    reply(asset, Body::from(asset.bytes), PAGE_CSP)
}

/// Use the stored theme for the first paint. Keep the remaining scripts inert until WASM is ready.
fn page(asset: &Asset) -> Response {
    let html = themed(asset.bytes);
    let csp = format!("{PAGE_CSP}{WASM_CSP}");
    reply(asset, Body::from(html), &csp)
}

/// The opening animation and first paint start before settings load, so the theme is in the markup.
/// Unreadable settings keep the default.
fn themed(page: &'static [u8]) -> String {
    let theme = crate::storage::home()
        .ok()
        .map(|home| crate::storage::settings::load(&home))
        .and_then(|settings| {
            settings
                .get("web_theme")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "dark".to_owned());
    let page = String::from_utf8_lossy(page).into_owned();
    if !matches!(theme.as_str(), "light" | "dark") {
        return page;
    }
    page.replacen(
        "<html lang=\"en\">",
        &format!("<html lang=\"en\" data-theme=\"{theme}\">"),
        1,
    )
}

fn reply(asset: &Asset, body: Body, csp: &str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, asset.mime)
        .header(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_str(csp).expect("the page policy is a valid header value"),
        )
        .body(body)
        .expect("asset headers are valid")
}

#[cfg(test)]
mod tests {
    use super::{ASSETS, PAGE_CSP};
    use crate::web::make_server;
    use std::thread::JoinHandle;
    use std::time::Duration;

    struct Running {
        _dir: tempfile::TempDir,
        port: u16,
        token: String,
        stop: Option<tokio::sync::oneshot::Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    impl Running {
        fn start() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let server = make_server(dir.path(), 0).unwrap();
            let port = server.port();
            let token = server.hub().token().to_owned();
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let thread = std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime
                    .block_on(server.serve_with_shutdown(super::router(), async move {
                        let _ = stopped.await;
                    }))
                    .unwrap();
            });
            Self {
                _dir: dir,
                port,
                token,
                stop: Some(stop),
                thread: Some(thread),
            }
        }

        fn client(&self) -> reqwest::Client {
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap()
        }

        fn url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            if let Some(stop) = self.stop.take() {
                let _ = stop.send(());
            }
            if let Some(thread) = self.thread.take() {
                thread.join().unwrap();
            }
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn asset(path: &str) -> &'static super::Asset {
        ASSETS
            .iter()
            .find(|asset| asset.path == path)
            .expect("every served path is in the table")
    }

    #[test]
    fn the_token_link_bootstraps_the_cookie_and_the_page_carries_the_wasm_policy() {
        let running = Running::start();
        runtime().block_on(async {
            let client = running.client();
            let bootstrap = client
                .get(running.url(&format!("/?token={}", running.token)))
                .send()
                .await
                .unwrap();
            assert_eq!(bootstrap.status(), 303);
            assert_eq!(bootstrap.headers()["location"], "/");
            let cookie = bootstrap.headers()["set-cookie"]
                .to_str()
                .unwrap()
                .to_owned();
            assert!(cookie.starts_with(&format!("freehand_token_{}=", running.port)));
            assert!(cookie.contains("HttpOnly"));
            assert!(cookie.contains("SameSite=Strict"));
            assert!(cookie.contains("Path=/"));
            let pair = cookie.split(';').next().unwrap().to_owned();

            let index = client
                .get(running.url("/"))
                .header(reqwest::header::COOKIE, pair)
                .send()
                .await
                .unwrap();
            assert_eq!(index.status(), 200);
            assert_eq!(index.headers()["content-type"], "text/html; charset=utf-8");
            assert_eq!(index.headers()["cache-control"], "no-store");
            assert_eq!(index.headers()["x-content-type-options"], "nosniff");
            assert_eq!(index.headers()["referrer-policy"], "no-referrer");
            let csp = index.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .to_owned();
            assert!(csp.starts_with(PAGE_CSP), "{csp}");
            assert!(
                csp.contains("script-src 'self' 'wasm-unsafe-eval'"),
                "{csp}"
            );
            assert!(!csp.contains("'unsafe-eval'"), "{csp}");
            let body = index.text().await.unwrap();
            assert!(body.starts_with("<!doctype html>"));
            assert!(
                body.contains(r#"<script type="module" src="/wasm/loader.js"></script>"#),
                "the page starts the packaged module"
            );
            assert!(
                !body.contains("/terminal.js"),
                "the native page uses the packaged terminal, not the legacy parser"
            );
            assert!(
                !body.contains("/timeline.js"),
                "the rail comes from WebAssembly"
            );
            assert!(
                !body.contains("/state.js") && !body.contains("/native-state.js"),
                "the packaged Wasm module installs saved UI state"
            );
            assert!(body.contains(r#"<script src="/native.js"></script>"#));
            for retired in [
                "/i18n.js",
                "/pen.js",
                "/splash.js",
                "/welcome-motion.js",
                "/native-scripts.js",
                "/settings-bridge.js",
            ] {
                assert!(
                    !body.contains(retired),
                    "the Rust bootstrap replaces {retired}"
                );
            }

            let refused = client.get(running.url("/")).send().await.unwrap();
            assert_eq!(refused.status(), 403);
        });
    }

    #[test]
    fn assets_keep_the_page_mime_types_and_carry_the_packaged_bytes() {
        let running = Running::start();
        runtime().block_on(async {
            let client = running.client();
            for path in ["/app.css", "/file-icons.css", "/favicon.svg"] {
                let response = client
                    .get(running.url(path))
                    .bearer_auth(&running.token)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200, "{path}");
                assert_eq!(
                    response.headers()["content-type"],
                    asset(path).mime,
                    "{path}"
                );
                assert_eq!(
                    response.headers()["content-security-policy"],
                    PAGE_CSP,
                    "{path}"
                );
                assert_eq!(
                    response.bytes().await.unwrap().as_ref(),
                    asset(path).bytes,
                    "{path}"
                );
            }

            let wasm = client
                .get(running.url("/wasm/freehand_web_bg.wasm"))
                .bearer_auth(&running.token)
                .send()
                .await
                .unwrap();
            assert_eq!(wasm.status(), 200);
            assert_eq!(wasm.headers()["content-type"], "application/wasm");
            let bytes = wasm.bytes().await.unwrap();
            assert_eq!(bytes.as_ref(), asset("/wasm/freehand_web_bg.wasm").bytes);
            assert!(bytes.starts_with(b"\0asm"), "a WebAssembly module");

            let bindings = client
                .get(running.url("/wasm/freehand_web.js"))
                .bearer_auth(&running.token)
                .send()
                .await
                .unwrap();
            assert_eq!(
                bindings.headers()["content-type"],
                "text/javascript; charset=utf-8"
            );
            let bindings = bindings.text().await.unwrap();
            assert!(bindings.contains("__wbg_init as default"));
            assert!(bindings.contains("freehand_web_bg.wasm"));

            let loader = client
                .get(running.url("/wasm/loader.js"))
                .bearer_auth(&running.token)
                .send()
                .await
                .unwrap();
            assert_eq!(
                loader.headers()["content-type"],
                "text/javascript; charset=utf-8"
            );
            assert!(
                loader
                    .text()
                    .await
                    .unwrap()
                    .contains(r#""/wasm/freehand_web.js""#)
            );
        });
    }

    #[test]
    fn model_icons_resolve_families_offline_and_serve_only_sandboxed_catalog_svgs() {
        let running = Running::start();
        runtime().block_on(async {
            let client = running.client();
            let response = client.post(running.url("/api/model-icons"))
                .bearer_auth(&running.token)
                .header("content-type", "application/json")
                .body(r#"{"models":["proxy/anthropic/claude-opus-9-1-preview", "gpt-5.2", "unknown-brand-9999"]}"#)
                .send().await.unwrap();
            assert_eq!(response.status(), 200);
            let result: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            assert_eq!(result["icons"], serde_json::json!({
                "proxy/anthropic/claude-opus-9-1-preview": "claude-color", "gpt-5.2": "openai",
                "unknown-brand-9999": ""
            }));

            let image = client.get(running.url("/api/model-icons/claude-color.svg"))
                .bearer_auth(&running.token).send().await.unwrap();
            assert_eq!(image.status(), 200);
            assert_eq!(image.headers()["content-type"], "image/svg+xml");
            assert!(image.headers()["content-security-policy"].to_str().unwrap().starts_with("sandbox;"));
            assert!(image.text().await.unwrap().starts_with("<svg"));
            for path in ["no-such.svg", "..%2Fauth.svg"] {
                let missing = client.get(running.url(&format!("/api/model-icons/{path}")))
                    .bearer_auth(&running.token).send().await.unwrap();
                assert_eq!(missing.status(), 404);
            }
        });
    }

    #[test]
    fn another_site_cannot_read_the_assets_through_a_foreign_host_header() {
        let running = Running::start();
        runtime().block_on(async {
            let response = running
                .client()
                .get(running.url("/app.js"))
                .bearer_auth(&running.token)
                .header(reqwest::header::HOST, "evil.example")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 403);
        });
    }
}
