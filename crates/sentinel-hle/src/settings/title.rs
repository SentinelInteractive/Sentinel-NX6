//! `SENTINEL_TITLE_SETTINGS`: fields of the title's settings block fixed by
//! the environment, for the many that have no variable of their own.
//!
//! A comma-separated list of `key=value`, the keys and values those of the
//! settings file, and of the name [`LEAN`], which stands for a list of its
//! own ([`LEAN_VALUES`]). A later entry wins over an earlier one, a variable
//! of an option's own over this one, and this one over the file. A number
//! need not be one the menu offers where the field is a float; a level or a
//! switch must be, since the title indexes tables with them.

use sentinel_game::settings::{Kind, SETTINGS, Setting, Target};

pub(super) const VAR: &str = "SENTINEL_TITLE_SETTINGS";

const LEAN: &str = "lean";

/// Less work for the card where the title's console values leave some: the
/// title's preset has nearly every quality at its lowest already. Medium is
/// the smallest map the title makes for the sun (1280, low is 1536).
const LEAN_VALUES: &[(&str, &str)] = &[
    ("lod_scale", "0.5"),
    ("directional_shadow_quality", "medium"),
    ("decal_quality", "low"),
    ("shadow_particle_shadows", "off"),
];

/// The largest number a float field takes from the variable.
const MOST: f64 = 1024.0;

fn value(s: &Setting, text: &str) -> Option<f64> {
    if let Some(c) = s.choices.iter().find(|c| c.text.eq_ignore_ascii_case(text)) {
        return Some(c.value);
    }
    let n = text.parse::<f64>().ok()?;
    let listed = s.choices.iter().any(|c| (c.value - n).abs() < 1e-4);
    let float = matches!(
        s.target,
        Target::Field {
            kind: Kind::F32,
            ..
        }
    );
    (listed || float && n > 0.0 && n <= MOST).then_some(n)
}

fn entry(key: &str, text: &str) -> Result<(&'static str, f64), String> {
    let s = SETTINGS
        .iter()
        .find(|s| s.key.eq_ignore_ascii_case(key))
        .ok_or_else(|| format!("`{key}` is no key of the settings file"))?;
    if !matches!(s.target, Target::Field { .. }) {
        return Err(format!("`{key}` is not a setting of the title's"));
    }
    if let Some(var) = s.env {
        return Err(format!("`{key}` has a variable of its own, {var}"));
    }
    value(s, text)
        .map(|v| (s.key, v))
        .ok_or_else(|| format!("`{text}` is not a value of `{key}`"))
}

/// The values `text` asks for by key, one a key, and what of it is not used
/// and why.
pub(super) fn parse(text: &str) -> (Vec<(&'static str, f64)>, Vec<String>) {
    let (mut values, mut refused) = (Vec::<(&'static str, f64)>::new(), Vec::new());
    let mut put = |found: Result<(&'static str, f64), String>| match found {
        Ok((key, v)) => {
            values.retain(|(k, _)| *k != key);
            values.push((key, v));
        }
        Err(why) => refused.push(why),
    };
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if part.eq_ignore_ascii_case(LEAN) {
            LEAN_VALUES.iter().for_each(|(k, v)| put(entry(k, v)));
            continue;
        }
        match part.split_once('=') {
            Some((k, v)) => put(entry(k.trim(), v.trim())),
            None => put(Err(format!("`{part}` is neither `key=value` nor `{LEAN}`"))),
        }
    }
    (values, refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_take_the_files_values_and_floats_any_number() {
        let (v, refused) = parse(
            " lod_scale=0.3, decal_quality=low ,rt_dynamic_shadows=off,small_cull_threshold=6",
        );
        assert_eq!(refused, Vec::<String>::new());
        assert_eq!(
            v,
            [
                ("lod_scale", 0.3),
                ("decal_quality", 0.0),
                ("rt_dynamic_shadows", 0.0),
                ("small_cull_threshold", 6.0)
            ]
        );
    }

    #[test]
    fn a_level_the_menu_does_not_offer_and_foreign_keys_are_refused() {
        for bad in [
            "decal_quality=7",
            "decal_quality=0.5",
            "lod_scale=0",
            "lod_scale=-1",
            "lod_scale=NaN",
            "lod_scale=inf",
            "lod_scale",
            "no_such_key=1",
            "frame_rate=60",
            "upscaler=fsr",
            "resolution=1280x720",
        ] {
            let (v, refused) = parse(bad);
            assert!(
                v.is_empty() && refused.len() == 1,
                "{bad}: {v:?} {refused:?}"
            );
        }
    }

    #[test]
    fn lean_is_all_taken_and_a_later_entry_wins() {
        let (v, refused) = parse("lean,lod_scale=0.25");
        assert_eq!(refused, Vec::<String>::new());
        assert_eq!(v.len(), LEAN_VALUES.len());
        assert!(v.contains(&("lod_scale", 0.25)));
        assert!(v.contains(&("directional_shadow_quality", 1.0)));
    }
}
