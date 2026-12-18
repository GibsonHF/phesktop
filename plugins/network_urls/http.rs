use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const MAX_BODY_BYTES: u64 = 2 * 1024 * 1024;
const MAX_REQUESTS_IN_FLIGHT: usize = 4;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

pub(super) struct HttpReply {
    pub(super) status: u16,
    pub(super) body: Vec<u8>,
}

pub(super) struct HttpRequest {
    pub(super) url: String,
    pub(super) headers: Vec<(&'static str, String)>,
    pub(super) json_body: Option<serde_json::Value>,
}

impl HttpRequest {
    pub(super) fn get(url: String) -> Self {
        Self {
            url,
            headers: Vec::new(),
            json_body: None,
        }
    }
}

pub(super) fn execute(request: &HttpRequest) -> Result<HttpReply, String> {
    if cfg!(test) {
        return Err("network access is disabled in tests".to_owned());
    }
    let agent = crate::gpui::hardened_http_agent_with_timeout(REQUEST_TIMEOUT);
    let mut call = match request.json_body {
        Some(_) => agent.post(&request.url),
        None => agent.get(&request.url),
    };
    call = call.set("User-Agent", "Phencord/1.0");
    for (name, value) in &request.headers {
        call = call.set(name, value);
    }
    let response = match &request.json_body {
        Some(body) => call.send_json(body),
        None => call.call(),
    };
    let response = match response {
        Ok(response) => response,
        Err(ureq::Error::Status(_, response)) => response,
        Err(err) => return Err(err.to_string()),
    };
    let status = response.status();
    let mut body = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY_BYTES)
        .read_to_end(&mut body)
        .map_err(|err| err.to_string())?;
    Ok(HttpReply { status, body })
}

pub(super) fn spawn(
    request: HttpRequest,
    done: impl FnOnce(Result<HttpReply, String>) + Send + 'static,
) -> bool {
    if IN_FLIGHT.fetch_add(1, Ordering::AcqRel) >= MAX_REQUESTS_IN_FLIGHT {
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name("phencord-http".to_owned())
        .spawn(move || {
            let result = execute(&request);
            IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
            done(result);
        });
    if spawned.is_err() {
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
        return false;
    }
    true
}
