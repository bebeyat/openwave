//! Optional, single-phone remote. Never expose the loopback media router or accept URLs.
use axum::{
    extract::{ConnectInfo, DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    time::timeout,
};
use uuid::Uuid;

pub mod online;

pub const PAIR_WINDOW: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Network {
    pub ip: Ipv4Addr,
    mask: Ipv4Addr,
}

impl Network {
    fn accepts(self, peer: Ipv4Addr) -> bool {
        (peer.is_private() || (self.ip.is_loopback() && peer == self.ip))
            && (peer & self.mask) == (self.ip & self.mask)
    }
}

pub fn networks() -> Vec<Network> {
    // UDP connect selects an interface without sending any packets.
    let preferred = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .ok()
        .and_then(|s| {
            s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
            Some(s.local_addr().ok()?.ip())
        });
    let mut networks: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.is_oper_up())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) if a.ip.is_private() => Some(Network {
                ip: a.ip,
                mask: a.netmask,
            }),
            _ => None,
        })
        .collect();
    networks.sort_by_key(|n| Some(std::net::IpAddr::V4(n.ip)) != preferred);
    networks
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Effect {
        change: EffectChange,
    },
    PhoneOffer {
        sdp: String,
    },
    PhoneReady,
    Computer,
    Shuffle,
    Repeat,
    Pair,
    State,
    Play,
    Pause,
    Next,
    Previous,
    Seek {
        seconds: f64,
        uid: u64,
    },
    Volume {
        value: f64,
    },
    Select {
        uid: u64,
    },
    Remove {
        uid: u64,
    },
    Up {
        uid: u64,
    },
    Down {
        uid: u64,
    },
    Art {
        uid: u64,
    },
    Lyrics {
        uid: u64,
        #[serde(default)]
        retry: bool,
    },
}

/// Each update touches only the selected setting, so a delayed phone event
/// cannot overwrite unrelated edits made on the desktop.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectChange {
    Speed { value: f64 },
    Pitch { value: f64 },
    Linked { value: bool },
    Reverb { value: crate::store::ReverbPreset },
    Mix { value: f64 },
    Bass { value: f64 },
    Drive { value: f64 },
    Fade { value: f64 },
    Level { value: bool },
    Band { index: usize, value: f64 },
    Curve { value: String },
    Quick { value: String },
    Reset,
}

pub struct Request {
    pub command: Command,
    pub token: String,
    pub peer: Ipv4Addr,
    pub reply: oneshot::Sender<Result<Value, StatusCode>>,
}

// Owned exclusively by the desktop task. A successful exchange consumes the QR secret.
pub struct Access {
    pub invite: String,
    paired: Option<(Ipv4Addr, String)>,
}

impl Access {
    pub fn new() -> Self {
        Self {
            invite: Uuid::new_v4().simple().to_string(),
            paired: None,
        }
    }
    pub fn paired(&self) -> bool {
        self.paired.is_some()
    }
    pub fn authorize(&mut self, req: &Request) -> Result<Option<Value>, StatusCode> {
        if let Some((peer, key)) = &self.paired {
            if *peer == req.peer && key == &req.token && !matches!(req.command, Command::Pair) {
                return Ok(None);
            }
        } else if matches!(req.command, Command::Pair) && self.invite == req.token {
            let key = Uuid::new_v4().simple().to_string();
            let reply = json!({"key":key});
            self.paired = Some((req.peer, key));
            return Ok(Some(reply));
        }
        Err(StatusCode::FORBIDDEN)
    }
}

#[derive(Clone)]
struct Service {
    net: Network,
    host: String,
    send: mpsc::Sender<Request>,
    page: Arc<str>,
}

async fn api(
    State(s): State<Service>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(command): Json<Command>,
) -> Result<Response, StatusCode> {
    let std::net::IpAddr::V4(peer) = addr.ip() else {
        return Err(StatusCode::FORBIDDEN);
    };
    if !s.net.accepts(peer)
        || headers
            .get(header::HOST)
            .is_none_or(|h| h != s.host.as_str())
        || headers
            .get(header::ORIGIN)
            .is_none_or(|h| h != format!("http://{}", s.host).as_str())
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() == 32)
        .ok_or(StatusCode::FORBIDDEN)?;
    let art = matches!(command, Command::Art { .. });
    let (reply, rx) = oneshot::channel();
    s.send
        .try_send(Request {
            command,
            token: token.into(),
            peer,
            reply,
        })
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let data = timeout(Duration::from_secs(10), rx)
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::GONE)??;
    if art {
        let (mime, bytes) = artwork(&data).await?;
        return Ok(([(header::CONTENT_TYPE, mime)], bytes).into_response());
    }
    Ok(Json(data).into_response())
}

async fn artwork(data: &Value) -> Result<(&'static str, Vec<u8>), StatusCode> {
    let url = data.as_str().ok_or(StatusCode::NOT_FOUND)?;
    let bytes = if let Some(hash) = url
        .strip_prefix(super::local_tags::COVER_SCHEME)
        .filter(|h| super::local_tags::valid_cover_hash(h))
    {
        tokio::fs::read(super::data_dir().join("covers").join(format!("{hash}.jpg")))
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?
    } else {
        super::palette_net::download(url)
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?
    };
    let mime = match image::guess_format(&bytes) {
        Ok(image::ImageFormat::Jpeg) => "image/jpeg",
        Ok(image::ImageFormat::Png) => "image/png",
        Ok(image::ImageFormat::WebP) => "image/webp",
        _ => return Err(StatusCode::NOT_FOUND),
    };
    Ok((mime, bytes))
}

pub async fn serve(
    listener: TcpListener,
    net: Network,
    page: String,
    send: mpsc::Sender<Request>,
) -> std::io::Result<()> {
    let host = listener.local_addr()?.to_string();
    let router = Router::new()
        .route("/",get(|State(s): State<Service>| async move { Html(s.page.to_string()) }))
        .route("/api",post(api))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(axum::middleware::map_response(|mut r: Response| async move {
            for (name, value) in [
                (header::CACHE_CONTROL,"no-store"),
                (header::REFERRER_POLICY,"same-origin"),
                (header::X_CONTENT_TYPE_OPTIONS,"nosniff"),
                (header::CONTENT_SECURITY_POLICY,"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src blob: data:; font-src data:; media-src blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"),
            ] {
                r.headers_mut().insert(name, value.parse().unwrap());
            }
            r
        }))
        .with_state(Service{net,host,send,page:page.into()});
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

#[cfg(test)]
mod tests;
