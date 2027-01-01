use topcoat::context::Cx;
use topcoat::router::header::{HeaderName, HeaderValue};
use topcoat::router::request::uri;
use topcoat::router::response::response_headers;
use topcoat::router::{Body, Layer, LayerFuture, Next, Path};

use crate::map_config::MapConfig;

/// Content-Security-Policy for both portals. No inline scripts or styles and
/// no `eval` (the Topcoat runtime is not used; spec Phase 0 spike results).
/// Listing photos are served from Cloud Storage.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
script-src 'self'; \
style-src 'self'; \
img-src 'self' https://storage.googleapis.com data:; \
font-src 'self'; \
connect-src 'self'; \
frame-ancestors 'none'; \
base-uri 'self'; \
form-action 'self'; \
object-src 'none'";

/// Content-Security-Policy for the admin portal: as [`CONTENT_SECURITY_POLICY`],
/// plus Cloud Storage in `connect-src` for direct signed-URL photo uploads.
pub const ADMIN_CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
script-src 'self'; \
style-src 'self'; \
img-src 'self' https://storage.googleapis.com data:; \
font-src 'self'; \
connect-src 'self' https://storage.googleapis.com; \
frame-ancestors 'none'; \
base-uri 'self'; \
form-action 'self'; \
object-src 'none'";

/// `Cache-Control` for HTML: pages vary by session and theme cookies, so
/// shared caches must not store them.
pub const HTML_CACHE_CONTROL: &str = "private, no-cache";

const HSTS: &str = "max-age=31536000; includeSubDomains";

/// `X-Robots-Tag` value for responses search engines must not index
/// (spec 102 §1.6).
pub const ROBOTS_NOINDEX: &str = "noindex, nofollow";

/// Whether robots.txt `rule` matches `path`, with search-engine semantics:
/// a prefix match where `*` stands for any run of characters.
/// `/listings/*/quote` matches `/listings/villa-x/quote?guests=2`.
pub fn robots_rule_matches(rule: &str, path: &str) -> bool {
    let mut parts = rule.split('*');
    let first = parts.next().unwrap_or_default();
    path.strip_prefix(first).is_some_and(|rest| {
        parts
            .try_fold(rest, |remaining, part| {
                remaining.find(part).map(|at| &remaining[at + part.len()..])
            })
            .is_some()
    })
}

/// Router layer that adds the CSP and hardening headers to every response
/// (including error pages), and private caching plus `Vary: Cookie` to HTML.
///
/// Cross-site request forgery is handled by Topcoat's default origin policy,
/// which rejects cross-origin state-changing requests.
///
/// Search engines are kept out by default (`X-Robots-Tag: noindex,
/// nofollow`, spec 102 §1.6): the guest portal opts in with
/// [`SecurityHeaders::indexable`], and the admin portal never can.
#[derive(Debug, Clone, Default)]
pub struct SecurityHeaders {
    hsts: bool,
    admin: bool,
    storage_origin: Option<String>,
    map: Option<MapConfig>,
    google_oauth_origin: Option<String>,
    indexable: bool,
    noindex_prefixes: Vec<String>,
}

/// `csp` with `origin` allowed wherever Cloud Storage is (`img-src`, and
/// `connect-src` for the admin portal). Origins that could break out of a
/// directive are refused.
pub fn csp_with_storage_origin(csp: &str, origin: &str) -> Option<String> {
    Some(origin)
        .filter(|o| !o.is_empty() && !o.contains([';', ',', '\'', ' ', '\n']))
        .map(|o| {
            csp.replace(
                "https://storage.googleapis.com",
                &format!("https://storage.googleapis.com {o}"),
            )
        })
}

/// `csp` with the map tiles allowed (spec 103 §1.12): the tile bucket path
/// in `connect-src` (style, tiles, glyphs and sprites are all fetched), and
/// `worker-src 'self'` for MapLibre's module worker. `img-src` is unchanged
/// (Phase 0 spike, spec §7).
///
/// Apply after [`csp_with_storage_origin`], which rewrites every
/// `https://storage.googleapis.com` and would otherwise widen the bucket
/// path to the whole host.
pub fn csp_with_map_origin(csp: &str, map: &MapConfig) -> String {
    csp.split("; ")
        .map(|directive| {
            if directive.starts_with("connect-src ") {
                format!("{directive} {}", map.origin())
            } else {
                directive.to_string()
            }
        })
        .chain(std::iter::once("worker-src 'self'".to_string()))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Normalizes `raw` to strictly `scheme://host[:port]` and appends it to `form-action` so
/// cross-origin POST redirects to a configured OAuth authorize URL do not violate strict CSP.
/// Origins containing delimiters or whitespace (`;`, `,`, `'`, spaces, control chars) or invalid
/// schemes are rejected (`None`).
pub fn csp_with_google_oauth_origin(csp: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains([';', ',', '\'', '\r', '\n', '\t'])
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }

    let parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let origin = match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    };

    Some(
        csp.split("; ")
            .map(|directive| {
                if directive.starts_with("form-action ") {
                    format!("{directive} {origin}")
                } else {
                    directive.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("; "),
    )
}

impl SecurityHeaders {
    /// Headers without HSTS (local development over plain HTTP).
    pub fn new() -> Self {
        Self::default()
    }

    /// The admin portal's headers ([`ADMIN_CONTENT_SECURITY_POLICY`]).
    pub fn admin() -> Self {
        Self {
            admin: true,
            ..Self::default()
        }
    }

    /// Also send `Strict-Transport-Security` (production, behind HTTPS).
    pub fn with_hsts(self, hsts: bool) -> Self {
        Self { hsts, ..self }
    }

    /// Also allow a local Cloud Storage emulator's origin (development only;
    /// see [`common::gcs::emulator_endpoint`]). `None` changes nothing.
    pub fn with_storage_origin(self, origin: Option<String>) -> Self {
        Self {
            storage_origin: origin,
            ..self
        }
    }

    /// Let search engines index responses (production guest portal only).
    /// Ignored for the admin portal, which is never indexable.
    pub fn indexable(self, indexable: bool) -> Self {
        Self { indexable, ..self }
    }

    /// robots.txt-style rules ([`robots_rule_matches`]) whose paths stay
    /// `noindex` even on an indexable site: `Disallow` alone does not stop
    /// an externally linked private URL from being indexed.
    pub fn noindex_prefixes<I>(self, prefixes: I) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        Self {
            noindex_prefixes: prefixes
                .into_iter()
                .map(|rule| rule.as_ref().to_string())
                .collect(),
            ..self
        }
    }

    fn noindex(&self, path: &str) -> bool {
        self.admin
            || !self.indexable
            || self
                .noindex_prefixes
                .iter()
                .any(|rule| robots_rule_matches(rule, path))
    }

    /// Also allow the map tiles' bucket path ([`csp_with_map_origin`]).
    /// `None` (maps off) changes nothing.
    pub fn with_map_origin(self, map: Option<&MapConfig>) -> Self {
        Self {
            map: map.cloned(),
            ..self
        }
    }

    /// Also allow the Google OAuth authorization origin (`GOOGLE_OAUTH_AUTH_URL`) in
    /// `form-action` ([`csp_with_google_oauth_origin`]). `None` leaves CSP unchanged.
    pub fn with_google_oauth_origin(self, origin: Option<String>) -> Self {
        Self {
            google_oauth_origin: origin,
            ..self
        }
    }

    fn content_security_policy(&self) -> HeaderValue {
        let base = if self.admin {
            ADMIN_CONTENT_SECURITY_POLICY
        } else {
            CONTENT_SECURITY_POLICY
        };
        if self.storage_origin.is_none() && self.map.is_none() && self.google_oauth_origin.is_none()
        {
            return HeaderValue::from_static(base);
        }
        // Storage origin first: it rewrites every Cloud Storage occurrence.
        let csp = self
            .storage_origin
            .as_deref()
            .and_then(|origin| csp_with_storage_origin(base, origin))
            .unwrap_or_else(|| base.to_string());
        let csp = self
            .map
            .as_ref()
            .map(|map| csp_with_map_origin(&csp, map))
            .unwrap_or(csp);
        let csp = self
            .google_oauth_origin
            .as_deref()
            .and_then(|origin| csp_with_google_oauth_origin(&csp, origin))
            .unwrap_or(csp);
        HeaderValue::from_str(&csp).unwrap_or_else(|_| HeaderValue::from_static(base))
    }

    fn static_headers(&self) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
        [
            ("x-content-type-options", "nosniff"),
            ("x-frame-options", "DENY"),
            ("referrer-policy", "strict-origin-when-cross-origin"),
            (
                "permissions-policy",
                "camera=(), microphone=(), geolocation=()",
            ),
            ("cross-origin-opener-policy", "same-origin"),
        ]
        .into_iter()
        .chain(self.hsts.then_some(("strict-transport-security", HSTS)))
    }
}

impl Layer for SecurityHeaders {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            let queued = response_headers(cx);
            queued.append(
                HeaderName::from_static("content-security-policy"),
                self.content_security_policy(),
            );
            for (name, value) in self.static_headers() {
                queued.append(
                    HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                );
            }
            // Queued, like the CSP, so error responses carry it too.
            if self.noindex(uri(cx).path()) {
                queued.append(
                    HeaderName::from_static("x-robots-tag"),
                    HeaderValue::from_static(ROBOTS_NOINDEX),
                );
            }
            let mut response = next.run(cx, body).await?;
            let is_html = response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("text/html"));
            if is_html {
                let headers = response.headers_mut();
                headers.insert(
                    HeaderName::from_static("cache-control"),
                    HeaderValue::from_static(HTML_CACHE_CONTROL),
                );
                headers.append(
                    HeaderName::from_static("vary"),
                    HeaderValue::from_static("Cookie"),
                );
            }
            Ok(response)
        })
    }
}

#[cfg(test)]
mod oauth_csp_tests {
    use super::*;
    use crate::map_config::MapConfig;

    fn sample_map() -> Result<MapConfig, Box<dyn std::error::Error>> {
        Ok(MapConfig::parse(
            "https://storage.googleapis.com/our-places-gcs-map-tiles-dev/v20261113",
            None,
        )?)
    }

    #[test]
    fn google_oauth_origin_extends_form_action_without_loosening_script_or_img()
    -> Result<(), Box<dyn std::error::Error>> {
        let map = sample_map()?;
        // Unset leaves byte-for-byte identical baseline CSP on both portals
        let guest_default = SecurityHeaders::default().content_security_policy();
        assert_eq!(guest_default.to_str()?, CONTENT_SECURITY_POLICY);

        let admin_default = SecurityHeaders::admin().content_security_policy();
        assert_eq!(admin_default.to_str()?, ADMIN_CONTENT_SECURITY_POLICY);

        // Google origin alone (when storage and map are None) must NOT hit the early-return bug
        let guest_oauth = SecurityHeaders::default()
            .with_google_oauth_origin(Some(
                "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            ))
            .content_security_policy();
        let guest_str = guest_oauth.to_str()?;
        assert!(guest_str.contains("form-action 'self' https://accounts.google.com"));
        assert!(guest_str.contains("script-src 'self';"));
        assert!(!guest_str.contains("/o/oauth2"));

        // Works combined with storage origin & map tiles on admin and guest
        let combined = SecurityHeaders::admin()
            .with_storage_origin(Some("http://127.0.0.1:4443".to_string()))
            .with_map_origin(Some(&map))
            .with_google_oauth_origin(Some("http://127.0.0.1:9009/authorize".to_string()))
            .content_security_policy();
        let combined_str = combined.to_str()?;
        assert!(combined_str.contains("form-action 'self' http://127.0.0.1:9009"));
        assert!(combined_str.contains("script-src 'self';"));
        assert!(combined_str.contains("http://127.0.0.1:4443"));
        assert!(combined_str.contains("worker-src 'self'"));

        // Injection attempts are rejected cleanly
        assert_eq!(
            csp_with_google_oauth_origin(
                CONTENT_SECURITY_POLICY,
                "https://accounts.google.com; script-src 'unsafe-inline'"
            ),
            None
        );
        assert_eq!(
            csp_with_google_oauth_origin(CONTENT_SECURITY_POLICY, "javascript:alert(1)"),
            None
        );

        Ok(())
    }
}
