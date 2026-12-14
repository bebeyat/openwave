//! Outbound WebSocket transport. The worker sees a random room identifier and
//! ciphertext. The key and pairing invitation are carried in the URL fragment.
use super::{artwork, Command, Request};
use crate::backend::share::{connector, hex, random32};
use futures_util::{SinkExt, StreamExt};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_tungstenite::{
    connect_async_tls_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};

const HOST: &str = "openwave-remote.vionic2.workers.dev";
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct Connection {
    pub url: String,
    socket: Socket,
    key: LessSafeKey,
}

#[derive(Deserialize)]
struct Packet {
    id: u64,
    token: String,
    body: Command,
}

fn decrypt(key: &LessSafeKey, bytes: &mut [u8]) -> Option<Packet> {
    let (iv, data) = bytes.split_at_mut_checked(12)?;
    let plain = key
        .open_in_place(
            Nonce::try_assume_unique_for_key(iv).ok()?,
            Aad::from(b"ow-command-v1"),
            data,
        )
        .ok()?;
    serde_json::from_slice(plain).ok()
}

fn encrypt(key: &LessSafeKey, id: u64, status: u16, data: &[u8]) -> Option<Message> {
    let mut frame = Vec::with_capacity(data.len() + 38);
    let mut iv = [0u8; 12];
    getrandom::fill(&mut iv).ok()?;
    frame.extend_from_slice(&iv);
    frame.extend_from_slice(&id.to_be_bytes());
    frame.extend_from_slice(&status.to_be_bytes());
    frame.extend_from_slice(data);
    let tag = key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(iv),
            Aad::from(b"ow-response-v1"),
            &mut frame[12..],
        )
        .ok()?;
    frame.extend_from_slice(tag.as_ref());
    Some(Message::Binary(frame.into()))
}

pub async fn connect(invite: &str, lang: &str) -> Option<Connection> {
    let secret = random32().ok()?;
    let room = hex(&Sha256::digest(secret));
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &secret).ok()?);
    let config = WebSocketConfig::default()
        .max_message_size(Some(16 * 1024))
        .max_frame_size(Some(16 * 1024));
    let (socket, _) = timeout(
        Duration::from_secs(12),
        connect_async_tls_with_config(
            format!("wss://{HOST}/v1/host/{room}"),
            Some(config),
            false,
            Some(connector()),
        ),
    )
    .await
    .ok()?
    .ok()?;
    let url = format!("https://{HOST}/?lang={lang}#{}.{invite}", hex(&secret));
    Some(Connection { url, socket, key })
}

impl Connection {
    pub async fn serve(mut self, tx: mpsc::Sender<Request>) -> Option<()> {
        let mut last = 0;
        let mut covers = tokio::task::JoinSet::new();
        let mut keepalive = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                _=keepalive.tick()=>self.socket.send(Message::Ping(Default::default())).await.ok()?,
                Some(result)=covers.join_next()=>{
                    let (id,bytes): (u64,Option<Vec<u8>>)=result.ok()?;
                    let status=if bytes.is_some(){200}else{404};
                    self.socket.send(encrypt(&self.key,id,status,&bytes.unwrap_or_default())?).await.ok()?;
                }
                frame=self.socket.next()=>{
                    let mut bytes=match frame?.ok()?{
                        Message::Binary(b)=>b.to_vec(),
                        Message::Close(_)=>return None,
                        _=>continue,
                    };
                    let Some(Packet{id,token,body})=decrypt(&self.key,&mut bytes) else {continue};
                    if id<=last {
                        self.socket.send(encrypt(&self.key,id,403,&[])?).await.ok()?;
                        continue;
                    }
                    let art=matches!(body,Command::Art{..});
                    let (reply,rx)=oneshot::channel();
                    // Authorization is bound to the per-session key, not a changing mobile IP.
                    tx.send(Request{token,command:body,peer:Ipv4Addr::LOCALHOST,reply}).await.ok()?;
                    let (status,data)=match rx.await.ok()? {
                        Ok(value)=>{
                            last=id;
                            if art {
                                covers.abort_all();
                                while covers.join_next().await.is_some() {}
                                covers.spawn(async move{(id,artwork(&value).await.ok().map(|(_,bytes)|bytes))});
                                continue;
                            }
                            (200,serde_json::to_vec(&value).ok()?)
                        }
                        Err(code)=>(code.as_u16(),vec![]),
                    };
                    self.socket.send(encrypt(&self.key,id,status,&data)?).await.ok()?;
                }
            }
        }
    }
}
