//! Only the open phone view requests text. Reuse the desktop lookup and its consent gate.
use crate::features::player::{
    lyric_logic,
    lyrics_state::{self, LyricsView, LYRICS},
};
use crate::{model::Track, store};
use dioxus::prelude::*;
use serde_json::{json, Value};

fn view(track: &Track, enabled: bool) -> LyricsView {
    if !enabled && !track.is_local() {
        return LyricsView::Disabled;
    }
    let entry = LYRICS.peek();
    if entry.track_id.as_ref() != Some(&track.id) {
        return LyricsView::Idle;
    }
    match &entry.view {
        LyricsView::Disabled if enabled => LyricsView::Idle,
        LyricsView::Ready(l) if !enabled && l.provider != "LRC" => LyricsView::Disabled,
        v => v.clone(),
    }
}

pub(super) fn state(track: &Track) -> Value {
    let enabled = store::settings().get().lyrics_enabled;
    let v = view(track, enabled);
    let translated = matches!(&v,LyricsView::Ready(l) if lyrics_state::translation_for(&track.id,l.synced.len()).is_some());
    let status = match v {
        LyricsView::Idle => "idle",
        LyricsView::Loading => "loading",
        LyricsView::Ready(_) => "ready",
        LyricsView::Disabled => "disabled",
        LyricsView::NotFound => "none",
        LyricsView::Failed(_) => "failed",
    };
    json!({"status":status,"translated":translated,"offset":store::library().get().lyric_offset(&track.id)})
}

pub(super) fn response(track: &Track, retry: bool) -> Value {
    let enabled = store::settings().get().lyrics_enabled;
    match view(track, enabled) {
        LyricsView::Idle => lyrics_state::request(track, false),
        LyricsView::Failed(_) if retry => lyrics_state::request(track, true),
        LyricsView::Ready(l) => {
            let result = if l.synced.is_empty() {
                json!({"plain":l.plain})
            } else {
                let translations = lyrics_state::translation_for(&track.id, l.synced.len());
                let mut lines = Vec::new();
                let mut bytes = 0;
                for (i, line) in l.synced.iter().enumerate() {
                    let words = lyric_logic::word_spans(&l.synced, i)
                        .into_iter()
                        .map(|w| (w.text, w.start_ms, w.end_ms))
                        .collect::<Vec<_>>();
                    let row = json!([
                        line.start_ms,
                        words,
                        translations.as_ref().and_then(|t| t.get(i))
                    ]);
                    bytes += row.to_string().len() + 1;
                    if bytes > 900_000 {
                        return json!({"failed":true});
                    }
                    lines.push(row);
                }
                json!({"lines":lines,"lead":lyric_logic::LEAD_MS,"pause":lyric_logic::MANUAL_SCROLL_PAUSE_MS})
            };
            // Leave room for encryption and base64 on the relay.
            if result.to_string().len() > 900_000 {
                return json!({"failed":true});
            }
            return result;
        }
        _ => {}
    }
    Value::Null
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::player::lyrics_state::LyricsEntry;
    use crate::model::Lyrics;

    #[test]
    fn local_words_follow_desktop_timing_without_an_online_lookup() {
        let mut dom = VirtualDom::new(|| rsx! {});
        dom.rebuild_in_place();
        dom.in_scope(ScopeId::ROOT, || {
            let track = Track {
                id: "local-test".into(),
                ..Default::default()
            };
            let mut l = crate::backend::lyrics::parse("[00:03.00]One two\n[00:05.00]Three");
            l.provider = "LRC".into();
            *LYRICS.write() = LyricsEntry {
                track_id: Some(track.id.clone()),
                view: LyricsView::Ready(l.into()),
            };
            let result = response(&track, false);
            assert_eq!(
                result["lines"][0][1],
                json!([["One ", 3000, 4000], ["two", 4000, 5000]])
            );
            LYRICS.write().view = LyricsView::Ready(
                Lyrics {
                    plain: "Cached online".into(),
                    ..Default::default()
                }
                .into(),
            );
            assert_eq!(view(&track, false), LyricsView::Disabled);
            assert_eq!(view(&Track::default(), false), LyricsView::Disabled);
        });
    }
}
