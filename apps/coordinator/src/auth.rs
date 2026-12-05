//! Passwörter (argon2), Tokens (SHA-256-Hash in der DB), Login-Rate-Limit und Client-IP.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::state::AppState;

/// Mindestlänge neuer Passwörter.
pub const MIN_PASSWORD_LEN: usize = 8;
/// Höchstlänge eines Benutzernamens in Zeichen (Anlegen und Login).
pub const MAX_USERNAME_CHARS: usize = 64;

pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| anyhow::anyhow!("Passwort-Hash fehlgeschlagen: {e}"))?;
    Ok(hash.to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), hash)
        .is_ok()
}

/// Scheinbar-Hash, damit Login-Versuche für unbekannte Nutzer genauso lange dauern.
pub fn dummy_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_password("dummy-passwort-fuer-timing").unwrap_or_default())
}

/// Zufälliges 32-Byte-Token, hex-kodiert (64 Zeichen).
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes[..]);
    hex::encode(bytes)
}

/// SHA-256 des Tokens (so liegt es in `session.token_hash`).
pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// Token aus `Authorization: Bearer <token>`.
pub fn bearer_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    let v = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = v.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then(|| token.trim())
}

/// Wert eines Cookies aus dem `Cookie`-Header.
pub fn cookie_value<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// Höchstens so viele Passwortprüfungen gleichzeitig: argon2 braucht je ~19 MiB und einen Kern,
/// unbegrenzt parallele Logins würden sonst den Speicher sprengen.
static VERIFY_SLOTS: Semaphore = Semaphore::const_new(4);

/// [`verify_password`] auf einem Blocking-Thread, höchstens 4 gleichzeitig (übrige warten).
pub async fn verify_password_limited(password: String, hash: String) -> bool {
    let Ok(permit) = VERIFY_SLOTS.acquire().await else {
        return false;
    };
    tokio::task::spawn_blocking(move || {
        // Der Platz bleibt belegt, bis argon2 fertig ist, auch wenn der Client abbricht.
        let _permit = permit;
        verify_password(&password, &hash)
    })
    .await
    .unwrap_or(false)
}

/// Netz in CIDR-Schreibweise (`10.0.0.0/8`, `fd00::/8`; ohne `/` eine einzelne Adresse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    prefix: u8,
}

impl Cidr {
    pub fn parse(s: &str) -> Option<Self> {
        let (ip, prefix) = match s.trim().split_once('/') {
            Some((ip, p)) => (ip.parse::<IpAddr>().ok()?, Some(p.parse::<u8>().ok()?)),
            None => (s.trim().parse::<IpAddr>().ok()?, None),
        };
        let ip = ip.to_canonical();
        let max = if ip.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        (prefix <= max).then_some(Self { net: ip, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let (net, ip, bits) = match (self.net, ip.to_canonical()) {
            (IpAddr::V4(n), IpAddr::V4(a)) => (u32::from(n).into(), u32::from(a).into(), 32),
            (IpAddr::V6(n), IpAddr::V6(a)) => (u128::from(n), u128::from(a), 128),
            _ => return false,
        };
        let shift = bits - u32::from(self.prefix);
        net.checked_shr(shift) == ip.checked_shr(shift)
    }
}

/// Darf `ip` uns `X-Forwarded-For` liefern? Ohne Liste (`GALA_TRUSTED_PROXIES`): Loopback und
/// private Netze (RFC 1918, ULA, Link-Local), denn Caddy verbindet aus dem Docker-Netz.
fn trusted_proxy(ip: IpAddr, proxies: &[Cidr]) -> bool {
    if !proxies.is_empty() {
        return proxies.iter().any(|c| c.contains(ip));
    }
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// IP des Clients. Kommt die Verbindung von einem vertrauenswürdigen Proxy, zählt
/// `X-Forwarded-For`: von rechts der erste Eintrag, der kein vertrauenswürdiger Proxy ist
/// (sonst der linke). Caddy ersetzt den Header fremder Clients, statt ihn zu ergänzen.
pub fn client_ip(
    peer: Option<SocketAddr>,
    headers: &axum::http::HeaderMap,
    proxies: &[Cidr],
) -> String {
    let mut ip = peer.map(|p| p.ip().to_canonical());
    if ip.is_none_or(|p| trusted_proxy(p, proxies)) {
        let hops: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .collect();
        for hop in hops.iter().rev() {
            let Ok(addr) = hop.parse::<IpAddr>() else {
                break;
            };
            ip = Some(addr.to_canonical());
            if !trusted_proxy(addr, proxies) {
                break;
            }
        }
    }
    ip.map_or_else(|| "unbekannt".into(), |ip| ip.to_string())
}

/// Extractor für die Client-IP (nie fehlerhaft).
pub struct ClientIp(pub String);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0);
        Ok(Self(client_ip(
            peer,
            &parts.headers,
            &state.cfg.trusted_proxies,
        )))
    }
}

/// Begrenzung der Login-Versuche (nur im Speicher), zweifach: je Nutzername + IP (schützt ein
/// Konto, ohne dass ein Fremder es von überall aussperren kann) und je IP über alle Namen
/// (gegen das Durchprobieren vieler Namen).
#[derive(Clone)]
pub struct LoginLimiter {
    inner: Arc<Mutex<HashMap<String, Vec<Instant>>>>,
    per_user_ip: usize,
    per_ip: usize,
    window: Duration,
}

impl LoginLimiter {
    pub fn new(per_user_ip: usize, per_ip: usize, window: Duration) -> Self {
        Self {
            inner: Arc::default(),
            per_user_ip,
            per_ip,
            window,
        }
    }

    fn keys(username: &str, ip: &str) -> [String; 2] {
        [
            format!("u:{}|{ip}", username.to_lowercase()),
            format!("ip:{ip}"),
        ]
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<Instant>>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Zählt einen Versuch, bevor das Passwort geprüft wird: parallele Anfragen können die
    /// Grenze so nicht überholen. Gesperrt: `Err(Wartezeit)`, der Versuch zählt dann nicht.
    pub fn try_begin(&self, username: &str, ip: &str) -> Result<(), Duration> {
        self.try_begin_at(username, ip, Instant::now())
    }

    fn try_begin_at(&self, username: &str, ip: &str, now: Instant) -> Result<(), Duration> {
        let mut map = self.lock();
        let keys = Self::keys(username, ip);
        let mut wait: Option<Duration> = None;
        for (key, max) in keys.iter().zip([self.per_user_ip, self.per_ip]) {
            // Nur vorhandene Einträge prüfen: abgelehnte Versuche dürfen keine neuen Schlüssel
            // anlegen, sonst füllt ein gesperrter Client den Speicher mit Fantasienamen.
            let Some(list) = map.get_mut(key) else {
                continue;
            };
            list.retain(|t| now.duration_since(*t) < self.window);
            if let Some(oldest) = list.first().filter(|_| list.len() >= max) {
                let w = self.window.saturating_sub(now.duration_since(*oldest));
                wait = Some(wait.map_or(w, |x| x.max(w)));
            }
        }
        if let Some(w) = wait {
            return Err(w);
        }
        for key in keys {
            map.entry(key).or_default().push(now);
        }
        Ok(())
    }

    /// Anmeldung gelungen: Versuche des Kontos von dieser IP vergessen, den Versuch bei der IP
    /// zurücknehmen.
    pub fn succeeded(&self, username: &str, ip: &str) {
        let mut map = self.lock();
        let [user_key, ip_key] = Self::keys(username, ip);
        map.remove(&user_key);
        if let Some(list) = map.get_mut(&ip_key) {
            list.pop();
        }
    }

    /// Entfernt abgelaufene Einträge (periodisch aufrufen).
    pub fn prune(&self) {
        let now = Instant::now();
        self.lock().retain(|_, list| {
            list.retain(|t| now.duration_since(*t) < self.window);
            !list.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue, header};

    #[test]
    fn token_hash_is_sha256_hex_of_token() {
        // SHA-256("abc")
        assert_eq!(
            hex::encode(hash_token("abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(hash_token("x"), hash_token("x"));
        assert_ne!(hash_token("x"), hash_token("y"));
    }

    #[test]
    fn tokens_are_random_and_64_hex_chars() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn password_roundtrip() {
        let h = hash_password("geheim123").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("geheim123", &h));
        assert!(!verify_password("falsch", &h));
        assert!(!verify_password("x", "kein-hash"));
    }

    #[test]
    fn bearer_parsing() {
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer abc123"),
        );
        assert_eq!(bearer_token(&h), Some("abc123"));
        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(bearer_token(&h), None);
        assert_eq!(bearer_token(&HeaderMap::new()), None);
    }

    #[test]
    fn cookie_parsing() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; gala_admin=tok; b=2"),
        );
        assert_eq!(cookie_value(&h, "gala_admin"), Some("tok"));
        assert_eq!(cookie_value(&h, "x"), None);
    }

    fn xff(v: &'static str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", HeaderValue::from_static(v));
        h
    }

    #[test]
    fn forwarded_for_from_loopback_and_private_proxies() {
        let h = xff("10.0.0.5, 127.0.0.1");
        let lo: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        // Caddy im Docker-Netz
        let docker: SocketAddr = "172.18.0.3:5000".parse().unwrap();
        let mapped: SocketAddr = "[::ffff:172.18.0.3]:5000".parse().unwrap();
        let ext: SocketAddr = "203.0.113.9:5000".parse().unwrap();
        assert_eq!(client_ip(Some(lo), &h, &[]), "10.0.0.5");
        assert_eq!(client_ip(Some(docker), &h, &[]), "10.0.0.5");
        assert_eq!(client_ip(Some(mapped), &h, &[]), "10.0.0.5");
        // fremde Gegenstelle: Header zählt nicht
        assert_eq!(client_ip(Some(ext), &h, &[]), "203.0.113.9");
        // ohne Header: die Gegenstelle selbst
        assert_eq!(
            client_ip(Some(docker), &HeaderMap::new(), &[]),
            "172.18.0.3"
        );
    }

    #[test]
    fn forwarded_for_takes_rightmost_untrusted_hop() {
        let docker: SocketAddr = "172.18.0.3:5000".parse().unwrap();
        // Gefälschter linker Eintrag, dahinter die echte öffentliche Adresse
        let h = xff("1.1.1.1, 198.51.100.7, 10.0.0.2");
        assert_eq!(client_ip(Some(docker), &h, &[]), "198.51.100.7");
        // Unlesbarer Eintrag: letzter lesbarer davor
        assert_eq!(
            client_ip(Some(docker), &xff("kaputt, 10.0.0.9"), &[]),
            "10.0.0.9"
        );
    }

    #[test]
    fn configured_proxies_replace_default() {
        let proxies = [Cidr::parse("172.18.0.0/16").unwrap()];
        let caddy: SocketAddr = "172.18.0.3:5000".parse().unwrap();
        let lan: SocketAddr = "192.168.1.9:5000".parse().unwrap();
        let h = xff("10.0.0.5");
        assert_eq!(client_ip(Some(caddy), &h, &proxies), "10.0.0.5");
        // private, aber nicht in der Liste: Header zählt nicht
        assert_eq!(client_ip(Some(lan), &h, &proxies), "192.168.1.9");
    }

    #[test]
    fn cidr_parsing_and_matching() {
        let c = Cidr::parse("10.10.0.0/16").unwrap();
        assert!(c.contains("10.10.200.1".parse().unwrap()));
        assert!(!c.contains("10.11.0.1".parse().unwrap()));
        assert!(c.contains("::ffff:10.10.0.1".parse().unwrap()));
        let single = Cidr::parse("192.168.1.5").unwrap();
        assert!(single.contains("192.168.1.5".parse().unwrap()));
        assert!(!single.contains("192.168.1.6".parse().unwrap()));
        let v6 = Cidr::parse("fd00::/8").unwrap();
        assert!(v6.contains("fd12::1".parse().unwrap()));
        assert!(!v6.contains("10.0.0.1".parse().unwrap()));
        assert!(
            Cidr::parse("::/0")
                .unwrap()
                .contains("2001:db8::1".parse().unwrap())
        );
        assert!(
            Cidr::parse("0.0.0.0/0")
                .unwrap()
                .contains("8.8.8.8".parse().unwrap())
        );
        for bad in ["", "10.0.0.0/33", "fd00::/129", "x/8", "10.0.0.0/-1"] {
            assert_eq!(Cidr::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn limiter_counts_before_check_and_success_resets() {
        let l = LoginLimiter::new(3, 100, Duration::from_secs(60));
        for _ in 0..3 {
            assert!(l.try_begin("Anna", "1.2.3.4").is_ok());
        }
        // Der vierte Versuch wird abgelehnt, bevor das Passwort geprüft wird.
        assert!(l.try_begin("ANNA", "1.2.3.4").is_err());
        // Anderer Ort: der Admin ist dort nicht ausgesperrt.
        assert!(l.try_begin("anna", "9.9.9.9").is_ok());
        l.succeeded("anna", "1.2.3.4");
        assert!(l.try_begin("anna", "1.2.3.4").is_ok());
    }

    #[test]
    fn limiter_limits_per_ip_across_usernames() {
        let l = LoginLimiter::new(5, 3, Duration::from_secs(60));
        for name in ["a", "b", "c"] {
            assert!(l.try_begin(name, "6.6.6.6").is_ok());
        }
        assert!(l.try_begin("d", "6.6.6.6").is_err());
        assert!(l.try_begin("d", "7.7.7.7").is_ok());
        // Ein Erfolg nimmt den eigenen Versuch bei der IP zurück.
        l.succeeded("c", "6.6.6.6");
        assert!(l.try_begin("d", "6.6.6.6").is_ok());
    }

    #[test]
    fn rejected_attempts_create_no_entries() {
        let l = LoginLimiter::new(5, 2, Duration::from_secs(60));
        assert!(l.try_begin("a", "6.6.6.6").is_ok());
        assert!(l.try_begin("b", "6.6.6.6").is_ok());
        for i in 0..100 {
            assert!(l.try_begin(&format!("x{i}"), "6.6.6.6").is_err());
        }
        // Nur die zwei angenommenen Versuche (je Name + IP) und der IP-Schlüssel.
        assert_eq!(l.lock().len(), 3);
    }

    #[test]
    fn limiter_window_expires() {
        let l = LoginLimiter::new(1, 10, Duration::from_secs(10));
        let now = Instant::now();
        assert!(l.try_begin_at("a", "ip", now).is_ok());
        let wait = l.try_begin_at("a", "ip", now).unwrap_err();
        assert!(wait <= Duration::from_secs(10));
        assert!(
            l.try_begin_at("a", "ip", now + Duration::from_secs(11))
                .is_ok()
        );
    }

    #[tokio::test]
    async fn limited_verification_checks_password() {
        let h = hash_password("geheim123").unwrap();
        assert!(verify_password_limited("geheim123".into(), h.clone()).await);
        assert!(!verify_password_limited("falsch".into(), h).await);
    }
}
