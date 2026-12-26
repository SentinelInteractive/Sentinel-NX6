use super::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PolledInput {
    pub(crate) keys: Vec<u8>,
    pub(crate) buttons: u32,
    pub(crate) left_x: f32,
}

pub(crate) fn poll(keys: &[u8], buttons: u32, left_x: f32) -> PolledInput {
    let pads = [
        Some(PadState {
            buttons,
            left_x,
            ..PadState::default()
        }),
        None,
        None,
        None,
    ];
    let keys = keys
        .iter()
        .map(|&virtual_key| KeyState {
            virtual_key,
            ..KeyState::default()
        })
        .collect();
    let (pads, keys) = menu_input(pads, keys);
    let pad = pads[0].expect("the connected fake pad remains connected");
    PolledInput {
        keys: keys.iter().map(|key| key.virtual_key).collect(),
        buttons: pad.buttons,
        left_x: pad.left_x,
    }
}
