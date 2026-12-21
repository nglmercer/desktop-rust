//! Port of `app/src/lib/api.ts` (`API` class) and `app/src/lib/http.ts`.
//!
//! Desktop's renderer owned the token (via `AccountsStore` + keytar) and
//! injected it with `API.setTokenProvider`. In Rust the token never leaves the
//! process: [`ApiClient`] reads it from the OS credential store on each
//! request and only returns safe response data to the webview.

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::{AppError, Result};
use crate::models::account::{Account, ApiIdentity, ApiRepository};
use crate::storage::SecureStore;

use super::endpoints::{USER_AGENT, get_absolute_url, get_dot_com_api_endpoint};

#[derive(Debug, Clone)]
pub struct ApiClient {
    client: reqwest::blocking::Client,
    secure: SecureStore,
}

/// Fields sent when creating a pull request.
pub struct PullRequestInput<'a> {
    pub title: &'a str,
    pub head: &'a str,
    pub base: &'a str,
    pub body: &'a str,
}

impl ApiClient {
    pub fn new(secure: SecureStore) -> Result<Self> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client, secure })
    }

    pub fn token_for(&self, account: &Account) -> Option<String> {
        self.secure
            .get_item(&account.key(), &account.login)
            .ok()
            .flatten()
    }

    /// `request()` in `http.ts`: bearer auth, JSON accept headers, error text.
    fn request_raw(
        &self,
        method: reqwest::Method,
        endpoint: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<reqwest::blocking::Response> {
        let url = get_absolute_url(endpoint, path);
        let mut builder = self
            .client
            .request(method, &url)
            .header("Accept", "application/vnd.github.v3+json, application/json")
            .header("Content-Type", "application/json")
            .header("X-GitHub-Client", USER_AGENT);
        if let Some(token) = token {
            builder = builder.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(body) = body {
            builder = builder.json(body);
        }
        let response = builder.send()?;
        if !response.status().is_success() {
            return Err(AppError::msg(format!(
                "GitHub API {url} returned {} {}",
                response.status().as_u16(),
                response.status().canonical_reason().unwrap_or("error")
            )));
        }
        Ok(response)
    }

    pub fn request<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        endpoint: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<T> {
        let response = self.request_raw(method, endpoint, path, token, body)?;
        Ok(response.json::<T>()?)
    }

    pub fn request_value(
        &self,
        method: reqwest::Method,
        endpoint: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Value> {
        self.request(method, endpoint, path, token, body)
    }

    /// `/user` — `fetchUser()`.
    pub fn fetch_user(&self, endpoint: &str, token: &str) -> Result<ApiIdentity> {
        self.request(reqwest::Method::GET, endpoint, "/user", Some(token), None)
    }

    /// `/users/{login}` — public profile of any user, authenticated as the
    /// account so rate limits and private visibility match the signed-in
    /// identity. Mirrors `api.fetchUser(login)` in the renderer API.
    pub fn fetch_user_named(
        &self,
        endpoint: &str,
        token: &str,
        login: &str,
    ) -> Result<ApiIdentity> {
        if login.is_empty()
            || login
                .bytes()
                .any(|b| !(b.is_ascii_alphanumeric() || b == b'-'))
        {
            return Err(AppError::msg(format!("Invalid user login '{login}'")));
        }
        self.request(
            reqwest::Method::GET,
            endpoint,
            &format!("/users/{login}"),
            Some(token),
            None,
        )
    }

    /// `/user/emails`.
    pub fn fetch_emails(&self, endpoint: &str, token: &str) -> Result<Value> {
        self.request_value(
            reqwest::Method::GET,
            endpoint,
            "/user/emails",
            Some(token),
            None,
        )
    }

    /// `/user/repos?affiliation=owner,collaborator,organization_member`
    /// (Desktop's `streamUserRepositories`), with `Link:` pagination.
    /// `organization_member` is part of the API default and of the
    /// renderer's split streams; without it, repositories owned by an
    /// organization the user belongs to never appear.
    pub fn fetch_user_repositories(
        &self,
        endpoint: &str,
        token: &str,
    ) -> Result<Vec<ApiRepository>> {
        let mut all = Vec::new();
        let mut path =
            "/user/repos?per_page=100&affiliation=owner,collaborator,organization_member"
                .to_string();
        for _ in 0..20 {
            let response =
                self.request_raw(reqwest::Method::GET, endpoint, &path, Some(token), None)?;
            let next = response
                .headers()
                .get("link")
                .and_then(|v| v.to_str().ok())
                .and_then(super::endpoints::get_next_page_path_from_link);
            let mut page: Vec<ApiRepository> = response.json()?;
            all.append(&mut page);
            match next {
                Some(url) => path = url,
                None => break,
            }
        }
        Ok(all)
    }

    pub fn fetch_repository(
        &self,
        endpoint: &str,
        token: &str,
        owner: &str,
        name: &str,
    ) -> Result<ApiRepository> {
        self.request(
            reqwest::Method::GET,
            endpoint,
            &format!("/repos/{owner}/{name}"),
            Some(token),
            None,
        )
    }

    pub fn fetch_pull_requests(
        &self,
        endpoint: &str,
        token: &str,
        owner: &str,
        name: &str,
    ) -> Result<Value> {
        self.request_value(
            reqwest::Method::GET,
            endpoint,
            &format!("/repos/{owner}/{name}/pulls?state=open&per_page=100"),
            Some(token),
            None,
        )
    }

    pub fn create_pull_request(
        &self,
        endpoint: &str,
        token: &str,
        owner: &str,
        name: &str,
        input: PullRequestInput<'_>,
    ) -> Result<Value> {
        self.request_value(
            reqwest::Method::POST,
            endpoint,
            &format!("/repos/{owner}/{name}/pulls"),
            Some(token),
            Some(&json!({ "title": input.title, "head": input.head, "base": input.base, "body": input.body })),
        )
    }

    pub fn fetch_issues(
        &self,
        endpoint: &str,
        token: &str,
        owner: &str,
        name: &str,
    ) -> Result<Value> {
        self.request_value(
            reqwest::Method::GET,
            endpoint,
            &format!("/repos/{owner}/{name}/issues?state=open&per_page=100"),
            Some(token),
            None,
        )
    }

    pub fn fetch_check_runs(
        &self,
        endpoint: &str,
        token: &str,
        owner: &str,
        name: &str,
        sha: &str,
    ) -> Result<Value> {
        self.request_value(
            reqwest::Method::GET,
            endpoint,
            &format!("/repos/{owner}/{name}/commits/{sha}/check-runs"),
            Some(token),
            None,
        )
    }

    pub fn graphql(
        &self,
        endpoint: &str,
        token: &str,
        query: &str,
        variables: Value,
    ) -> Result<Value> {
        self.request_value(
            reqwest::Method::POST,
            endpoint,
            "/graphql",
            Some(token),
            Some(&json!({ "query": query, "variables": variables })),
        )
    }

    /// `/desktop/avatar-token` — used by the authenticated-image filter.
    pub fn fetch_avatar_token(&self, endpoint: &str, token: &str) -> Result<Value> {
        self.request_value(
            reqwest::Method::GET,
            endpoint,
            "/desktop/avatar-token",
            Some(token),
            None,
        )
    }

    pub fn delete_token(&self, endpoint: &str, token: &str) -> Result<()> {
        self.request_value(
            reqwest::Method::DELETE,
            endpoint,
            "/desktop/token",
            Some(token),
            None,
        )?;
        Ok(())
    }

    pub fn default_endpoint() -> String {
        get_dot_com_api_endpoint()
    }
}

/// Enterprise transport posture probes (Linux-first migration verification).
///
/// These probes empirically resolve the questions the roadmap's enterprise
/// recon raised statically: whether the host HTTP client trusts custom CAs
/// installed in the system store, and whether it honors proxy environment
/// variables. The client is built with the exact builder chain of
/// [`ApiClient::new`] because TLS/proxy posture is entirely determined by
/// reqwest's compiled features and builder configuration — the SecureStore
/// and JSON layers above it are irrelevant to transport behavior.
///
/// Environment variables are process-global, so all probes run inside a
/// single test function; no other test in this crate touches TLS or proxy
/// configuration, making the brief mutation window race-free in practice.
#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::TcpListener;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    struct EnvGuard {
        entries: Vec<(&'static str, Option<String>)>,
    }

    impl EnvGuard {
        fn set(vars: &[(&'static str, &str)]) -> Self {
            let entries = vars
                .iter()
                .map(|(key, value)| {
                    let saved = std::env::var(key).ok();
                    unsafe { std::env::set_var(key, value) };
                    (*key, saved)
                })
                .collect();
            Self { entries }
        }
        fn clear(vars: &[&'static str]) -> Self {
            let entries = vars
                .iter()
                .map(|key| {
                    let saved = std::env::var(key).ok();
                    unsafe { std::env::remove_var(key) };
                    (*key, saved)
                })
                .collect();
            Self { entries }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, saved) in &self.entries {
                match saved {
                    Some(value) => unsafe { std::env::set_var(key, value) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
        }
    }

    fn probe_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "desktop-transport-probe-{}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(dir: &Path, program: &str, args: &[&str]) {
        let output = Command::new(program)
            .args(args)
            .current_dir(dir)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{program} {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn generate_ca_signed_server_cert(dir: &Path) {
        run(
            dir,
            "openssl",
            &[
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-keyout",
                "ca.key",
                "-out",
                "ca.crt",
                "-days",
                "1",
                "-nodes",
                "-subj",
                "/CN=desktop-test-ca",
            ],
        );
        run(
            dir,
            "openssl",
            &[
                "req",
                "-newkey",
                "rsa:2048",
                "-keyout",
                "server.key",
                "-out",
                "server.csr",
                "-nodes",
                "-subj",
                "/CN=localhost",
                "-addext",
                "subjectAltName=IP:127.0.0.1,DNS:localhost",
            ],
        );
        run(
            dir,
            "openssl",
            &[
                "x509",
                "-req",
                "-in",
                "server.csr",
                "-CA",
                "ca.crt",
                "-CAkey",
                "ca.key",
                "-CAcreateserial",
                "-out",
                "server.crt",
                "-days",
                "1",
                "-copy_extensions",
                "copy",
            ],
        );
    }

    fn free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    struct ServerChild(Child);
    impl Drop for ServerChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[allow(clippy::zombie_processes)]
    fn spawn_tls_server(dir: &Path, port: u16) -> ServerChild {
        let child = Command::new("openssl")
            .args([
                "s_server",
                "-accept",
                &port.to_string(),
                "-cert",
                "server.crt",
                "-key",
                "server.key",
                "-www",
                "-quiet",
                "-naccept",
                "20",
            ])
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Wait until the listener is ready. A bare TCP connect that is
        // dropped mid-handshake is tolerated by s_server in -naccept mode.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if std::net::TcpStream::connect(format!("127.0.0.1:{port}")).is_ok() {
                return ServerChild(child);
            }
            assert!(Instant::now() < deadline, "s_server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Build a client exactly as [`super::ApiClient::new`] does.
    fn probe_client() -> reqwest::blocking::Client {
        reqwest::blocking::Client::builder()
            .user_agent("desktop-transport-probe")
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap()
    }

    /// Count one accepted connection (if any) within `window` on `listener`.
    fn accept_probe(listener: TcpListener, window: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut byte = [0u8; 1];
                // The connection existing is the signal; reading is best-effort.
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let _ = stream.read(&mut byte);
                let _ = tx.send(true);
            }
        });
        rx.recv_timeout(window).is_ok()
    }

    #[test]
    fn enterprise_transport_posture() {
        // Probe A — custom CA trust. rustls-native-certs honors SSL_CERT_FILE
        // on Linux, so installing the test CA there is exactly what an
        // enterprise deployment does through the system store. If the client
        // trusts the server only with SSL_CERT_FILE set, native roots are
        // active; if it never trusts it, the Mozilla/webpki bundle is in use
        // and enterprise CAs are unreachable.
        let dir = probe_dir("tls");
        generate_ca_signed_server_cert(&dir);
        let port = free_port();
        let _server = spawn_tls_server(&dir, port);
        let url = format!("https://127.0.0.1:{port}/");

        {
            let _guard = EnvGuard::clear(&["SSL_CERT_FILE", "SSL_CERT_DIR"]);
            let untrusted = probe_client().get(&url).send();
            assert!(
                untrusted.is_err(),
                "self-signed server must not be trusted without the CA installed"
            );
        }

        let ca_file = dir.join("ca.crt");
        {
            let _guard = EnvGuard::set(&[("SSL_CERT_FILE", ca_file.to_str().unwrap())]);
            let trusted = probe_client().get(&url).send();
            assert!(
                trusted.is_ok(),
                "system-store CA must be trusted (native roots active): {trusted:?}"
            );
            assert_eq!(trusted.unwrap().status().as_u16(), 200);
        }

        // Probe B — proxy environment detection. The proxy listener does not
        // implement any protocol; which listener receives the connection is
        // the entire signal. NO_PROXY is emptied because typical developer
        // environments exclude localhost, which would mask the verdict.
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_port = target.local_addr().unwrap().port();
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_port = proxy.local_addr().unwrap().port();
        {
            let _guard = EnvGuard::set(&[
                ("HTTP_PROXY", &format!("http://127.0.0.1:{proxy_port}")),
                ("http_proxy", &format!("http://127.0.0.1:{proxy_port}")),
                ("NO_PROXY", ""),
                ("no_proxy", ""),
            ]);
            let proxy_hit = std::thread::spawn(move || accept_probe(proxy, Duration::from_secs(5)));
            let target_hit =
                std::thread::spawn(move || accept_probe(target, Duration::from_secs(5)));
            let _ = probe_client()
                .get(format!("http://127.0.0.1:{target_port}/"))
                .send();
            assert!(
                proxy_hit.join().unwrap(),
                "HTTP_PROXY must route the request through the proxy listener"
            );
            assert!(
                !target_hit.join().unwrap(),
                "the target must not be reached directly when a proxy is configured"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Endpoint-shape verification for the brokered user-by-login lookup:
    /// the request must target `/users/{login}` with the bearer token, and
    /// the GitHub snake_case payload must round-trip into the wire shape the
    /// renderer consumes. Plaintext loopback keeps the fixture trivial; TLS
    /// posture is covered by the enterprise probe above.
    #[test]
    fn fetch_user_named_targets_login_and_parses_wire_shape() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = r#"{"login":"octocat","id":101,"avatar_url":"https://avatars.example.com/octocat","type":"User","email":null,"name":"Mona Lisa"}"#;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 4096];
            let read = stream.read(&mut buf).unwrap_or(0);
            let _ = tx.send(String::from_utf8_lossy(&buf[..read]).to_string());
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            use std::io::Write;
            let _ = stream.write_all(response.as_bytes());
        });

        let endpoint = format!("http://127.0.0.1:{port}");
        let store_dir = probe_dir("user-named");
        let secure = crate::storage::SecureStore::new(store_dir.clone()).unwrap();
        let api = super::ApiClient::new(secure).unwrap();
        let user = api
            .fetch_user_named(&endpoint, "secret-token", "octocat")
            .unwrap();
        assert_eq!(user.login, "octocat");
        assert_eq!(user.id, 101);
        assert_eq!(user.kind.as_deref(), Some("User"));
        assert_eq!(user.name.as_deref(), Some("Mona Lisa"));

        let request = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            request.starts_with("GET /users/octocat "),
            "unexpected request line: {request}"
        );
        assert!(
            request.contains("authorization: Bearer secret-token")
                || request.contains("Authorization: Bearer secret-token"),
            "missing bearer header: {request}"
        );

        let _ = std::fs::remove_dir_all(&store_dir);
    }

    /// Organization repositories only come back when the request asks for
    /// the `organization_member` affiliation (the renderer's
    /// `streamUserRepositories` relies on the API default, which includes
    /// all three). Omitting it silently hides every repo owned by an
    /// organization the user belongs to but does not own or collaborate on
    /// directly.
    #[test]
    fn fetch_user_repositories_includes_organization_member_affiliation() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = r#"[{"name":"widget","full_name":"acme/widget","clone_url":"https://github.com/acme/widget.git","html_url":"https://github.com/acme/widget","owner":{"login":"acme","id":7,"type":"Organization"}}]"#;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 4096];
            let read = stream.read(&mut buf).unwrap_or(0);
            let _ = tx.send(String::from_utf8_lossy(&buf[..read]).to_string());
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            use std::io::Write;
            let _ = stream.write_all(response.as_bytes());
        });

        let endpoint = format!("http://127.0.0.1:{port}");
        let store_dir = probe_dir("user-repos-org");
        let secure = crate::storage::SecureStore::new(store_dir.clone()).unwrap();
        let api = super::ApiClient::new(secure).unwrap();
        let repos = api
            .fetch_user_repositories(&endpoint, "secret-token")
            .unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].full_name, "acme/widget");
        assert_eq!(
            repos[0].owner.as_ref().map(|owner| owner.login.as_str()),
            Some("acme")
        );

        let request = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            request.starts_with(
                "GET /user/repos?per_page=100&affiliation=owner,collaborator,organization_member "
            ),
            "organization repositories missing from affiliation: {request}"
        );

        let _ = std::fs::remove_dir_all(&store_dir);
    }
}
