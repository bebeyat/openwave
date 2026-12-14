//! The phone shares the player's ranges, presets, reset semantics and persistence.
use crate::backend::remote::EffectChange;
use crate::player::effects::{matching_quick, Fx, EQ_BUILTIN, EQ_FREQS, QUICK_PRESETS};
use serde_json::{json, Value};

pub(super) fn state(fx: Fx) -> Value {
    let curve = EQ_BUILTIN
        .iter()
        .find(|(_, _, bands)| *bands == fx.eq)
        .map(|p| p.0);
    json!({
        "speed":fx.speed, "pitch":fx.effective_pitch(), "linked":fx.linked,
        "reverb":fx.reverb, "mix":fx.mix, "bass":fx.bass, "drive":fx.drive,
        "fade":fx.fade, "level":fx.level, "eq":fx.eq, "frequencies":EQ_FREQS,
        "curve":curve, "quick":matching_quick(&fx), "active":!fx.is_neutral()
    })
}

pub(super) fn apply(fx: Fx, change: EffectChange) -> Fx {
    use EffectChange::*;
    match change {
        Speed { value } => fx.with_speed(value),
        Pitch { value } if !fx.linked => fx.with_pitch(value),
        Pitch { .. } => fx,
        Linked { value } => fx.with_linked(value),
        Reverb { value } => fx.with_reverb(value),
        Mix { value } => fx.with_mix(value),
        Bass { value } => fx.with_bass(value),
        Drive { value } => fx.with_drive(value),
        Fade { value } => fx.with_fade(value),
        Level { value } => fx.with_level(value),
        Band { index, value } => fx.with_band(index, value),
        Curve { value } => EQ_BUILTIN
            .iter()
            .find(|p| p.0 == value)
            .map_or(fx, |p| fx.with_eq(p.2)),
        Quick { value } => QUICK_PRESETS
            .iter()
            .find(|p| p.id == value)
            .map_or(fx, |p| fx.with_quick(p.fx)),
        Reset => fx.reset(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::remote::Command;
    use crate::store::ReverbPreset;

    fn command(fx: Fx, change: Value) -> Fx {
        let packet = json!({"action":"effect","change":change});
        let Command::Effect { change } = serde_json::from_value(packet).unwrap() else {
            panic!()
        };
        apply(fx, change)
    }

    #[test]
    fn presets_and_single_band_changes_match_desktop() {
        let fx = command(Fx::default(), json!({"kind":"quick","value":"slowed"}));
        assert_eq!(state(fx)["quick"], "slowed");
        assert_eq!(command(fx, json!({"kind":"pitch","value":5})), fx);
        let fx = command(fx, json!({"kind":"curve","value":"rock"}));
        assert_eq!(state(fx)["curve"], "rock");
        let edited = command(fx, json!({"kind":"band","index":3,"value":99}));
        assert_eq!(edited.eq[3], 12);
        assert_eq!(edited.eq[0], fx.eq[0]);
        assert!(state(edited)["curve"].is_null());
        assert_eq!(
            command(edited, json!({"kind":"band","index":10,"value":1})),
            edited
        );
        assert_eq!(
            command(edited, json!({"kind":"curve","value":"unknown"})),
            edited
        );
    }

    #[test]
    fn reverb_mix_and_reset_keep_listening_preferences() {
        let fx = Fx::default().with_level(true).with_fade(6.);
        let wet = command(fx, json!({"kind":"reverb","value":"cathedral"}));
        let wet = command(wet, json!({"kind":"mix","value":65}));
        assert_eq!(wet.reverb, ReverbPreset::Cathedral);
        assert_eq!(state(wet)["mix"], 65);
        assert_eq!(command(wet, json!({"kind":"reset"})), fx);
        assert!(serde_json::from_value::<Command>(
            json!({"action":"effect","change":{"kind":"reverb","value":"invalid"}})
        )
        .is_err());
    }
}
