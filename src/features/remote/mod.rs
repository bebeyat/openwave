//! Keep all player access on Dioxus's UI thread. Cancelling the task drops the
//! listener, authorization state and command receiver together.
mod lyrics;
mod sound;
use crate::backend::remote::{self, Access, Command, Network};
use crate::i18n::{language, t, translate};
use crate::player::effects;
use crate::player::{
    controller as ctl,
    queue::{Queue, QueueEntry},
};
use crate::ui::{
    Button, ButtonVariant, Dialog, DialogSize, IconButton, IconButtonSize, TooltipAlign,
};
use dioxus::core::{spawn_forever, Task};
use dioxus::prelude::*;
use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::mpsc};

const QUEUE_LIMIT: usize = 50;

static OPEN: GlobalSignal<bool> = Signal::global(|| false);
static SESSION: GlobalSignal<Option<Task>> = Signal::global(|| None);
static VIEW: GlobalSignal<View> = Signal::global(|| View::Off);

#[derive(Clone)]
enum View {
    Off,
    Starting,
    Failed,
    Expired,
    Invite(String, String, bool),
    Paired(String),
}

fn stop() {
    let task = SESSION.write().take();
    if let Some(task) = task {
        task.cancel();
        restore_output();
    }
    *VIEW.write() = View::Off;
}

fn start(net: Option<Network>) {
    stop();
    *VIEW.write() = View::Starting;
    let task = spawn_forever(async move {
        let result = run(net).await.unwrap_or(View::Failed);
        restore_output();
        *VIEW.write() = result;
        *SESSION.write() = None;
    });
    *SESSION.write() = Some(task);
}

fn qr_path(link: &str) -> Option<(usize, String)> {
    use std::fmt::Write;
    let code = qrcode::QrCode::new(link).ok()?;
    let n = code.width();
    let mut path = String::new();
    for y in 0..n {
        for x in 0..n {
            if code[(x, y)] == qrcode::Color::Dark {
                write!(path, "M{} {}h1v1h-1z", x + 4, y + 4).ok()?;
            }
        }
    }
    Some((n + 8, path))
}

fn mobile_page() -> String {
    let lang = language();
    let labels = [
        "player.play",
        "player.pause",
        "player.next",
        "player.previous",
        "player.volume",
        "player.seek",
        "remote.devices",
        "remote.computer",
        "remote.phone",
        "remote.audio_failed",
        "common.loading",
        "player.shuffle",
        "player.repeat",
        "player.repeat.one",
        "player.repeat.off",
        "player.repeat.all",
        "fx.bass",
        "fx.drive",
        "fx.eq",
        "fx.eq.bass",
        "fx.eq.electronic",
        "fx.eq.flat",
        "fx.eq.rock",
        "fx.eq.vocal",
        "fx.fade",
        "fx.level",
        "fx.linked",
        "fx.mix",
        "fx.off",
        "fx.pitch",
        "fx.quick",
        "fx.quick.concert",
        "fx.quick.nightcore",
        "fx.quick.normal",
        "fx.quick.slowed",
        "fx.reset",
        "fx.reverb",
        "fx.reverb.cathedral",
        "fx.reverb.hall",
        "fx.reverb.off",
        "fx.reverb.plate",
        "fx.reverb.room",
        "fx.reverb.salon",
        "fx.semitones",
        "fx.speed",
        "fx.title",
        "player.mute",
        "player.unmute",
        "player.queue",
        "player.next_up",
        "common.close",
        "common.more",
        "player.placeholder",
        "queue.up_next",
        "queue.up_next.empty",
        "queue.move_up",
        "queue.move_down",
        "queue.remove",
        "remote.lost",
        "common.retry",
        "remote.ended",
        "lyrics.title",
        "lyrics.loading",
        "lyrics.none",
        "lyrics.error.disabled",
        "lyrics.error.unavailable",
        "lyrics.unsynced",
    ];
    let messages: serde_json::Map<_, _> = crate::i18n::Lang::ALL
        .into_iter()
        .map(|language| {
            let dict = labels
                .into_iter()
                .map(|k| (k.to_owned(), Value::String(translate(language, k, &[]))))
                .collect();
            (language.code().to_owned(), Value::Object(dict))
        })
        .collect();
    use base64::{engine::general_purpose::STANDARD, Engine};
    include_str!("phone.html")
        .replace(
            "__FONT_LICENSE__",
            include_str!("../../../licenses/PlusJakartaSans-OFL-1.1.txt"),
        )
        .replace(
            "__MARK__",
            &STANDARD.encode(include_bytes!(
                "../../../assets/branding/openwave-emblem.png"
            )),
        )
        .replace(
            "__FONT__",
            &STANDARD.encode(include_bytes!(
                "../../../assets/fonts/plus-jakarta-sans-latin-wght-normal.woff2"
            )),
        )
        .replace(
            "__EXT__",
            &STANDARD.encode(include_bytes!(
                "../../../assets/fonts/plus-jakarta-sans-latin-ext-wght-normal.woff2"
            )),
        )
        .replace("__LANG__", lang.code())
        .replace(
            "__LABELS__",
            &Value::Object(messages).to_string().replace('<', "\\u003c"),
        )
}

async fn run(net: Option<Network>) -> Option<View> {
    use futures_util::future::Either;
    let mut access = Access::new();
    let (send, mut rx) = mpsc::channel(8);
    let online = net.is_none();
    let (link, server) = if let Some(net) = net {
        let listener = TcpListener::bind((net.ip, 0)).await.ok()?;
        let link = format!("http://{}/#{}", listener.local_addr().ok()?, access.invite);
        let page = mobile_page();
        (
            link,
            Either::Left(async move {
                let _ = remote::serve(listener, net, page, send).await;
            }),
        )
    } else {
        let connection = remote::online::connect(&access.invite, language().code()).await?;
        (
            connection.url.clone(),
            Either::Right(async move {
                connection.serve(send).await;
            }),
        )
    };
    let (size, path) = qr_path(&link)?;
    *VIEW.write() = View::Invite(format!("0 0 {size} {size}"), path, online);
    let deadline = tokio::time::sleep(remote::PAIR_WINDOW);
    tokio::pin!(server, deadline);
    loop {
        tokio::select! {
            biased;
            _=&mut deadline, if !access.paired()=>return Some(View::Expired),
            _=&mut server=>return None,
            Some(req)=rx.recv()=>{
                if req.reply.is_closed(){continue}
                let result = match access.authorize(&req) {
                    Ok(Some(key)) => {
                        *VIEW.write()=View::Paired(if online {"Internet".into()}else{req.peer.to_string()});
                        Ok(key)
                    },
                    Ok(None) => Ok(dispatch(req.command,online).await),
                    Err(error) => Err(error),
                };
                let _=req.reply.send(result);
            }
        }
    }
}

fn restore_output() {
    document::eval("window.owOutput?.restore()");
}

// Only the audio bridge can create a sender. Never expose a media URL or the
// loopback secret to the peer. SDP is a JSON string, not executable script.
async fn dispatch(command: Command, online: bool) -> Value {
    let call = match command {
        Command::PhoneOffer { sdp } if sdp.len() <= 14_000 => {
            format!("window.owOutput.offer({}, {online})", json!(sdp))
        }
        Command::PhoneOffer { .. } => return Value::Null,
        Command::PhoneReady => "window.owOutput.activate()".into(),
        Command::Computer => "window.owOutput.restore(), true".into(),
        other => return execute(other),
    };
    let mut eval = document::eval(&format!(
        "try {{ dioxus.send(await ({call})); }} catch {{ dioxus.send(null); }}"
    ));
    tokio::time::timeout(std::time::Duration::from_secs(8), eval.recv::<Value>())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Value::Null)
}

fn row(e: &QueueEntry) -> Value {
    json!({"uid":e.uid,"title":e.track.title,"artist":e.track.artists_label()})
}

fn snapshot(q: &Queue) -> Value {
    json!({"current":q.current().map(row),
        "queue":q.upcoming().iter().take(QUEUE_LIMIT).map(row).collect::<Vec<_>>(),
        "lyrics":q.current().map(|e|lyrics::state(&e.track)), "devices":true,"fx":sound::state(*effects::FX.peek()),"shuffle":q.shuffle(),"repeat":q.repeat(),
        "playing":ctl::STATUS.peek().is_active(),"position":*ctl::POSITION.peek(),
        "duration":ctl::display_duration(),"volume":if *ctl::MUTED.peek(){0.0}else{*ctl::VOLUME.peek()}})
}

fn editable(q: &Queue, uid: u64) -> Option<usize> {
    q.upcoming()
        .iter()
        .take(QUEUE_LIMIT)
        .position(|e| e.uid == uid)
}

fn execute(command: Command) -> Value {
    use Command::*;
    match command {
        Effect { change } => effects::update(|fx| sound::apply(fx, change)),
        Shuffle => ctl::toggle_shuffle(),
        Repeat => ctl::cycle_repeat(),
        Play => ctl::resume(),
        Pause => ctl::pause(),
        Next => ctl::next(),
        Previous => ctl::previous(),
        Volume { value } if (0.0..=1.0).contains(&value) => ctl::set_volume(value),
        Seek { seconds, uid }
            if ctl::QUEUE.peek().current_uid() == Some(uid)
                && (0.0..=ctl::display_duration()).contains(&seconds) =>
        {
            ctl::seek_to(seconds)
        }
        Lyrics { uid, retry } => {
            let q = ctl::QUEUE.peek();
            return q
                .current()
                .filter(|e| e.uid == uid)
                .map(|e| lyrics::response(&e.track, retry))
                .unwrap_or(Value::Null);
        }
        Art { uid } => {
            return json!(ctl::QUEUE
                .peek()
                .current()
                .filter(|e| e.uid == uid)
                .and_then(|e| e.track.cover.as_ref())
                .map(|c| c.url.as_str()))
        }
        Select { uid } | Remove { uid } | Up { uid } | Down { uid } => {
            let index = editable(&ctl::QUEUE.peek(), uid);
            if let Some(i) = index {
                match command {
                    Select { .. } => ctl::play_uid(uid),
                    Remove { .. } => ctl::remove_uid(uid),
                    Up { .. } if i > 0 => ctl::move_uid_by(uid, -1),
                    Down { .. } if i + 1 < QUEUE_LIMIT => ctl::move_uid_by(uid, 1),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    snapshot(&ctl::QUEUE.peek())
}

#[component]
pub fn RemoteButton() -> Element {
    let active = SESSION.read().is_some();
    rsx! {
        IconButton {
            id:"ow-remote-btn",icon:"smartphone",label:t("remote.title"),
            size:IconButtonSize::Sm,pressed:Some(active),indicator:active,haspopup:"dialog",
            tooltip_align:TooltipAlign::End,
            onclick:move |_| *OPEN.write()=true,
        }
    }
}

#[component]
pub fn RemoteDialog() -> Element {
    let active = SESSION.read().is_some();
    let view = VIEW.read().clone();
    rsx! {
        Dialog {
            open:OPEN(),on_close:move |_| *OPEN.write()=false,
            title:t("remote.title"),size:DialogSize::Md,
            footer:Some(rsx!{
                Button {variant:ButtonVariant::Ghost,onclick:move |_| *OPEN.write()=false,{t("common.close")}}
                if active {
                    Button {variant:ButtonVariant::Danger,onclick:move |_|stop(),{t("listen.end")}}
                }
            }),
            div {class:"flex flex-col gap-4",
                match view {
                    View::Starting=>rsx!{crate::ui::Spinner {}},
                    View::Invite(bounds,modules,online)=>rsx!{
                        p {class:"text-sm text-muted",{if online {t("remote.online_scan")} else {t("remote.scan")}}}
                        svg {width:"232",height:"232",style:"margin:auto;background:white;max-width:100%",view_box:bounds,
                            "shape-rendering":"crispEdges",
                            path {fill:"black",d:modules}
                        }
                    },
                    View::Paired(ip)=>rsx!{p {{t("remote.paired")} " · {ip}"}},
                    state=>rsx!{
                        if matches!(state,View::Expired) { p {{t("remote.ended")}} }
                        if matches!(state,View::Failed) { p {{t("remote.lost")}} }
                        Button {icon:"smartphone",onclick:move |_|start(None),{t("remote.online")}}
                        p {class:"text-sm text-muted",{t("remote.relay")}}
                        details {
                            summary {class:"cursor-pointer text-sm",{t("remote.local")}}
                            div {class:"mt-4 flex flex-col gap-4",
                                p {class:"text-sm text-muted",{t("remote.info")}}
                                Networks {}
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Networks() -> Element {
    let mut nets = use_signal(remote::networks);
    rsx! {
        for net in nets() {
            Button {key:"{net.ip}",icon:"smartphone",onclick:move |_|start(Some(net)),{t("sleep.start")} " · {net.ip}"}
        }
        if nets.read().is_empty(){
            p {{t("remote.lost")}}
            Button {onclick:move |_|nets.set(remote::networks()),{t("common.retry")}}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cover, Track};

    #[test]
    fn phone_sees_metadata_only_and_can_edit_upcoming_entries() {
        let mut dom = VirtualDom::new(|| rsx! {});
        dom.rebuild_in_place();
        dom.in_scope(ScopeId::ROOT, || {
            let track = Track {
                id: "local-private-id".into(),
                title: "Song".into(),
                duration_ms: 120000,
                cover: Some(Cover {
                    url: "owcover:0123456789abcdef".into(),
                    ..Default::default()
                }),
                ..Default::default()
            };
            *ctl::QUEUE.write() = Queue::new().play_now(&vec![track; 55], 0, 0);
            let state = execute(Command::State);
            assert_eq!(state["current"]["uid"], 0);
            assert_eq!(state["queue"].as_array().unwrap().len(), QUEUE_LIMIT);
            assert!(!state.to_string().contains("private-id"));
            assert!(!state.to_string().contains("owcover"));
            assert!(execute(Command::Lyrics {
                uid: 1,
                retry: false
            })
            .is_null());
            assert_eq!(state["lyrics"]["status"], "idle");
            assert!(execute(Command::Art { uid: 1 }).is_null());
            assert_eq!(execute(Command::Art { uid: 0 }), "owcover:0123456789abcdef");
            assert_eq!(
                execute(Command::Seek {
                    seconds: 32.,
                    uid: 0
                })["position"],
                32.
            );
            assert_eq!(
                execute(Command::Seek {
                    seconds: 40.,
                    uid: 1
                })["position"],
                32.
            );
            assert_eq!(execute(Command::Remove { uid: 0 })["current"]["uid"], 0);
            assert_eq!(execute(Command::Up { uid: 1 })["queue"][0]["uid"], 1);
            assert_eq!(execute(Command::Down { uid: 1 })["queue"][0]["uid"], 2);
            assert_eq!(execute(Command::Remove { uid: 2 })["queue"][0]["uid"], 1);
            execute(Command::Remove { uid: 54 });
            assert_eq!(ctl::QUEUE.peek().len(), 54);
        });
    }

    #[test]
    fn qr_includes_quiet_zone_and_mobile_labels_are_embedded() {
        let (size, path) =
            qr_path("http://192.168.1.42:12345/#0123456789abcdef0123456789abcdef").unwrap();
        assert!(size >= 29 && path.starts_with("M4 4"));
        let html = mobile_page();
        assert!(!html.contains("__LABELS__"));
        assert!(!html.contains("__LANG__"));
        assert!(html.contains("player.play"));
        for token in ["__MARK__", "__FONT__", "__EXT__"] {
            assert!(!html.contains(token));
        }
    }
}
