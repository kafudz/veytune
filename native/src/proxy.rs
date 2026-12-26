//! External HTTP proxy, set once at startup through the environment so that
//! everything that opens a connection picks it up: yt-dlp, curl, mpv/ffmpeg
//! and the community posts fetch.

/// An address nothing listens on. Used when the proxy is switched on but
/// unusable, so that traffic fails instead of going out directly.
const BLOCKED: &str = "http://127.0.0.1:9";

const VARIABLES: [&str; 6] = [
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
];

/// Turn what the user typed into `http://[user:password@]host:port`.
/// SOCKS is refused: ffmpeg, which streams the video for mpv, cannot use
/// it and would connect directly.
pub fn normalize(input: &str) -> Result<String, &'static str> {
    let input = input.trim().trim_end_matches('/');
    let rest = match input.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
        Some(_) => return Err("Only HTTP proxies are supported (http://host:port)"),
        None => input,
    };
    if rest.chars().any(|c| c.is_whitespace() || c.is_control()) || rest.contains(['/', '?', '#']) {
        return Err("Use the form host:port, without spaces or a path");
    }
    let address = rest.rsplit_once('@').map_or(rest, |(_, address)| address);
    let valid = address.rsplit_once(':').is_some_and(|(host, port)| {
        !host.is_empty() && port.parse::<u16>().is_ok_and(|port| port > 0)
    });
    if !valid {
        return Err("Enter a host and a port, e.g. 127.0.0.1:8118");
    }
    Ok(format!("http://{rest}"))
}

/// Call before any thread starts. With the setting off, proxy variables
/// already in the environment are left as they are.
pub fn apply(enabled: bool, url: &str) {
    if !enabled {
        return;
    }
    let proxy = normalize(url).unwrap_or_else(|error| {
        eprintln!("veytune: proxy not usable, blocking connections: {error}");
        BLOCKED.to_owned()
    });
    for name in VARIABLES {
        std::env::set_var(name, &proxy);
    }
    for name in ["no_proxy", "NO_PROXY"] {
        std::env::set_var(name, "localhost,127.0.0.1,::1");
    }
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn accepts_http_and_refuses_the_rest() {
        assert_eq!(
            normalize(" 127.0.0.1:8118/ ").unwrap(),
            "http://127.0.0.1:8118"
        );
        assert_eq!(
            normalize("HTTP://me:p@ss@proxy.lan:3128").unwrap(),
            "http://me:p@ss@proxy.lan:3128"
        );
        for bad in [
            "socks5://127.0.0.1:9050",
            "proxy.lan",
            "host:0",
            "a b:80",
            "h:80/x",
            "",
        ] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
    }
}
