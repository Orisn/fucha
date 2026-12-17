//! Restrict a prospective, feature-gated transfer fixture to a single owned HTTP resource.
//! This module does not create a listener, issue requests, open a file, or start a worker.
use reqwest::{
    Method, Request, Response, StatusCode,
    dns::{Name, Resolve, Resolving},
    header::{self, HeaderMap},
};
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
};
use url::Url;

use crate::download::Error;

pub(super) fn boundary() -> Error {
    Error::BadState("request or response is outside the isolated loopback fixture".into())
}

#[derive(Clone)]
pub(super) struct Origin(Url);

impl Origin {
    /// The future test supervisor passes the port of its own freshly bound IPv4 listener.
    #[allow(dead_code)]
    pub(super) fn for_listener(addr: SocketAddrV4) -> Result<Self, Error> {
        if *addr.ip() != Ipv4Addr::LOCALHOST || addr.port() < 1024 {
            return Err(boundary());
        }
        let url = Url::parse(&format!("http://{addr}/fucha-managed-fixture.bin"))
            .map_err(|_| boundary())?;
        Ok(Self(url))
    }

    pub(super) fn check_url(&self, url: &Url) -> Result<(), Error> {
        if self.0 == *url {
            Ok(())
        } else {
            Err(boundary())
        }
    }

    pub(super) fn check_request(&self, req: &Request) -> Result<(), Error> {
        self.check_url(req.url())?;
        if req.method() != Method::GET
            || req.body().is_some()
            || [
                header::HOST,
                header::COOKIE,
                header::AUTHORIZATION,
                header::PROXY_AUTHORIZATION,
            ]
            .iter()
            .any(|name| req.headers().contains_key(name))
        {
            return Err(boundary());
        }
        Ok(())
    }

    pub(super) fn check_response(&self, response: &Response) -> Result<(), Error> {
        self.check_url(response.url())?;
        Self::check_response_parts(response.status(), response.headers())
    }

    fn check_response_parts(status: StatusCode, headers: &HeaderMap) -> Result<(), Error> {
        if !matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT)
            || headers.contains_key(header::LOCATION)
            || headers.contains_key(header::REFRESH)
            || headers.contains_key(header::SET_COOKIE)
            || headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_none_or(|v| !v.eq_ignore_ascii_case("application/octet-stream"))
        {
            return Err(boundary());
        }
        Ok(())
    }
}

/// A numeric Http URL needs no DNS; no resolver fallback is allowed.
pub(super) struct RefuseNames;

impl Resolve for RefuseNames {
    fn resolve(&self, _: Name) -> Resolving {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "fixture cannot resolve host names",
            )
            .into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_pins_single_get_to_owned_port_and_path() {
        let owned = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 49153);
        let scope = Origin::for_listener(owned).unwrap();
        assert!(
            scope
                .check_request(&Request::new(Method::GET, scope.0.clone()))
                .is_ok()
        );
        for raw in [
            "http://127.0.0.1:49154/fucha-managed-fixture.bin",
            "http://127.0.0.1:49153/other.bin",
            "http://127.0.0.1:49153/fucha-managed-fixture.bin?token=not-allowed",
            "http://127.0.0.1:49153/fucha-managed-fixture.bin#fragment",
            "http://localhost:49153/fucha-managed-fixture.bin",
            "http://[::1]:49153/fucha-managed-fixture.bin",
            "http://127.0.0.2:49153/fucha-managed-fixture.bin",
            "http://user@127.0.0.1:49153/fucha-managed-fixture.bin",
            "https://127.0.0.1:49153/fucha-managed-fixture.bin",
            "ftp://127.0.0.1:49153/fucha-managed-fixture.bin",
        ] {
            assert!(scope.check_url(&Url::parse(raw).unwrap()).is_err());
        }
        assert!(Origin::for_listener(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 49153)).is_err());
        assert!(Origin::for_listener(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).is_err());
    }

    #[test]
    fn fixture_rejects_redirect_refresh_cookie_and_html_before_engine_processing() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/octet-stream"),
        );
        assert!(Origin::check_response_parts(StatusCode::OK, &headers).is_ok());
        assert!(Origin::check_response_parts(StatusCode::PARTIAL_CONTENT, &headers).is_ok());
        assert!(Origin::check_response_parts(StatusCode::FOUND, &headers).is_err());
        for name in [header::LOCATION, header::REFRESH, header::SET_COOKIE] {
            let mut unsafe_headers = headers.clone();
            unsafe_headers.insert(name, header::HeaderValue::from_static("inert"));
            assert!(Origin::check_response_parts(StatusCode::OK, &unsafe_headers).is_err());
        }
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/html"),
        );
        assert!(Origin::check_response_parts(StatusCode::OK, &headers).is_err());
    }

    #[test]
    fn fixture_rejects_post_credential_or_alternate_host_headers() {
        let owned = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 49153);
        let scope = Origin::for_listener(owned).unwrap();
        assert!(
            scope
                .check_request(&Request::new(Method::POST, scope.0.clone()))
                .is_err()
        );
        for name in [
            header::HOST,
            header::COOKIE,
            header::AUTHORIZATION,
            header::PROXY_AUTHORIZATION,
        ] {
            let mut req = Request::new(Method::GET, scope.0.clone());
            req.headers_mut()
                .insert(name, header::HeaderValue::from_static("inert"));
            assert!(scope.check_request(&req).is_err());
        }
        let mut req = Request::new(Method::GET, scope.0.clone());
        req.headers_mut().insert(
            header::RANGE,
            header::HeaderValue::from_static("bytes=0-99"),
        );
        assert!(scope.check_request(&req).is_ok());
    }
}
