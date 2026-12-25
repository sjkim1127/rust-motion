//! Keeps other web pages out of the local studio.
//!
//! The studio listens on `127.0.0.1`, but any page open in a browser on this machine can still send
//! it requests, and a foreign name can be made to resolve to it. So a request must name the studio
//! by a local name, and one that carries an `Origin` must come from the studio's own page.

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Whether `headers` are those of a request to this machine's studio on `port`, from itself or
/// from a program that is not a web page.
pub fn is_local_request(headers: &HeaderMap, port: u16) -> bool {
    let is_local = |authority: &str| {
        let (name, number) = match authority.rsplit_once(':') {
            Some((name, number)) => (name, number.parse().ok()),
            None => (authority, Some(80)),
        };
        number == Some(port) && (name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1")
    };
    let host = |value: &axum::http::HeaderValue| value.to_str().is_ok_and(&is_local);
    let origin = |value: &axum::http::HeaderValue| {
        let authority = value.to_str().ok().and_then(|v| v.strip_prefix("http://"));
        authority.is_some_and(&is_local)
    };
    headers.get(header::HOST).is_some_and(host) && headers.get(header::ORIGIN).is_none_or(origin)
}

/// Answer 403 to anything [`is_local_request`] rejects.
pub(crate) async fn refuse_foreign(
    State(port): State<u16>,
    request: Request,
    next: Next,
) -> Response {
    if is_local_request(request.headers(), port) {
        next.run(request).await
    } else {
        (
            StatusCode::FORBIDDEN,
            "the studio only answers its own pages",
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::is_local_request;
    use axum::http::{header, HeaderMap, HeaderValue};

    fn headers(host: Option<&str>, origin: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in [(header::HOST, host), (header::ORIGIN, origin)] {
            if let Some(value) = value {
                headers.insert(name, HeaderValue::from_str(value).unwrap());
            }
        }
        headers
    }

    #[test]
    fn accepts_the_local_names() {
        for name in ["localhost:1420", "127.0.0.1:1420"] {
            assert!(is_local_request(&headers(Some(name), None), 1420), "{name}");
            let origin = format!("http://{name}");
            assert!(is_local_request(&headers(Some(name), Some(&origin)), 1420));
        }
        // Browsers leave the default port out.
        assert!(is_local_request(
            &headers(Some("localhost"), Some("http://localhost")),
            80
        ));
    }

    #[test]
    fn refuses_everything_else() {
        let refused = [
            (None, None),
            (Some("evil.example:1420"), None),
            (Some("localhost.evil.example:1420"), None),
            (Some("localhost:1421"), None),
            (Some("localhost"), None),
            (Some("localhost:1420"), Some("http://evil.example")),
            (Some("localhost:1420"), Some("null")),
            (Some("localhost:1420"), Some("https://localhost:1420")),
            (Some("localhost:1420"), Some("http://localhost:1421")),
        ];
        for (host, origin) in refused {
            assert!(
                !is_local_request(&headers(host, origin), 1420),
                "accepted host {host:?} origin {origin:?}"
            );
        }
    }
}
