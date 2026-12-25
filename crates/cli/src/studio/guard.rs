//! Keeps web pages out of the studio.
//!
//! The server listens on loopback only, but a page open in the user's browser can still reach
//! it: a WebSocket upgrade and a "simple" POST are not held back by CORS, and a DNS-rebinding
//! page is same-origin with whatever its own name resolves to. So the `Host` of every request
//! has to name the loopback interface, and an `Origin`, which browsers send and scripts
//! normally do not, has to be that same host.
//!
//! This does not authenticate anyone: any local process can connect.

use axum::{
    extract::Request,
    http::{header, uri::Authority, HeaderMap, HeaderName, StatusCode},
    middleware::Next,
    response::Response,
};

/// Middleware that answers `403 Forbidden` to requests a web page elsewhere could have made.
pub(super) async fn require_local_caller(request: Request, next: Next) -> Response {
    let authority = request.uri().authority().map(Authority::as_str);
    match refusal(request.headers(), authority) {
        None => next.run(request).await,
        Some(reason) => super::error_response(StatusCode::FORBIDDEN, "forbidden", reason),
    }
}

/// Why a request with these headers is refused. `authority` is the request target's, which
/// HTTP/2 sends in place of `Host`.
fn refusal(headers: &HeaderMap, authority: Option<&str>) -> Option<&'static str> {
    let Ok(host) = single(headers, header::HOST) else {
        return Some("the request needs one readable Host header");
    };
    let Some(host) = host.or(authority).filter(|host| is_loopback(host)) else {
        return Some("Host is not localhost, 127.0.0.1 or [::1]");
    };
    match single(headers, header::ORIGIN) {
        Ok(None) => None,
        Ok(Some(origin))
            if origin
                .strip_prefix("http://")
                .is_some_and(|origin| origin.eq_ignore_ascii_case(host)) =>
        {
            None
        }
        _ => Some("Origin is not the studio's own"),
    }
}

/// The value of a header that may appear at most once.
fn single(headers: &HeaderMap, name: HeaderName) -> Result<Option<&str>, ()> {
    let mut values = headers.get_all(name).iter();
    let first = values.next().map(|value| value.to_str().map_err(|_| ()));
    if values.next().is_some() {
        return Err(());
    }
    first.transpose()
}

fn is_loopback(host: &str) -> bool {
    host.parse::<Authority>().is_ok_and(|authority| {
        let name = authority.host();
        name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "[::1]"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(host: &[&str], origin: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in host {
            headers.append(header::HOST, HeaderValue::from_str(value).unwrap());
        }
        for value in origin {
            headers.append(header::ORIGIN, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn only_loopback_hosts_and_their_own_origin_pass() {
        for (host, origin) in [
            ("localhost", "http://localhost"),
            ("LOCALHOST:1420", "http://localhost:1420"),
            ("127.0.0.1:1420", "http://127.0.0.1:1420"),
            ("[::1]:1420", "http://[::1]:1420"),
        ] {
            assert_eq!(refusal(&headers(&[host], &[]), None), None, "{host}");
            assert_eq!(refusal(&headers(&[host], &[origin]), None), None, "{host}");
        }
        for host in [
            "attacker.example",
            "localhost.attacker.example:1420",
            "127.0.0.1.attacker.example",
            "0.0.0.0:1420",
            "192.168.0.2:1420",
            "",
        ] {
            assert!(refusal(&headers(&[host], &[]), None).is_some(), "{host}");
        }
        for origin in [
            "null",
            "https://localhost:1420",
            "http://localhost:3000",
            "http://127.0.0.1:1420",
            "http://localhost:1420.attacker.example",
        ] {
            let headers = headers(&["localhost:1420"], &[origin]);
            assert!(refusal(&headers, None).is_some(), "{origin}");
        }
    }

    #[test]
    fn accepts_the_local_names() {
        // Browsers leave the default port out.
        for name in ["localhost:1420", "127.0.0.1:1420", "localhost"] {
            assert_eq!(refusal(&headers(&[name], &[]), None), None, "{name}");
            let origin = format!("http://{name}");
            let headers = headers(&[name], &[&origin]);
            assert_eq!(refusal(&headers, None), None, "{name}");
        }
    }

    #[test]
    fn refuses_everything_else() {
        let refused: [(&[&str], &[&str]); 7] = [
            (&[], &[]),
            (&["evil.example:1420"], &[]),
            (&["localhost.evil.example:1420"], &[]),
            (&["localhost:1420"], &["http://evil.example"]),
            (&["localhost:1420"], &["null"]),
            (&["localhost:1420"], &["https://localhost:1420"]),
            (&["localhost:1420"], &["http://localhost:1421"]),
        ];
        for (host, origin) in refused {
            assert!(
                refusal(&headers(host, origin), None).is_some(),
                "accepted host {host:?} origin {origin:?}"
            );
        }
        // A `Host` with another port than the studio's passes, so that a forwarded port works.
        // That lets no web page in: a browser sets `Host` from the address it connects to, and a
        // page from another port of this machine has that port in its `Origin`, not in `Host`.
        for host in ["localhost:1421", "localhost:8000"] {
            assert_eq!(refusal(&headers(&[host], &[]), None), None, "{host}");
        }
    }

    #[test]
    fn missing_or_repeated_headers_are_refused() {
        assert!(refusal(&headers(&[], &[]), None).is_some());
        assert_eq!(refusal(&headers(&[], &[]), Some("localhost:1420")), None);
        let twice = headers(&["localhost", "attacker.example"], &[]);
        assert!(refusal(&twice, None).is_some());
        let twice = headers(
            &["localhost"],
            &["http://localhost", "http://attacker.example"],
        );
        assert!(refusal(&twice, None).is_some());
    }
}
