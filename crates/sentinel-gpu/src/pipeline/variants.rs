//! Sampler-override variants: pipelines whose host blob's name changed
//! because `SENTINEL_ANISOTROPY` changed its static samplers.
//!
//! A title pipeline's key (`make::key_of`) does not hold the static
//! samplers (they come from the shaders' translations, not its graphics
//! state), so a listed pipeline stays listed across a sampler override
//! change. Its blob name (`blobs::name`) does hold the root signature,
//! which holds `MaxAnisotropy` (`host.rs`), so the old blob is not found
//! under the new name and it is compiled anew. When the least anisotropy
//! differs from the one the last completed hold wrote beside the lists,
//! every listed pipeline is held for before the title gets its input,
//! the drawn and dispatched ones first (`make::on_first_lane`), instead of
//! the rest being left to the background after a `drawn` hold.
//!
//! `SENTINEL_VARIANT_WARMING=0` or `off` turns it off. The state file is
//! written only when the hold completes, so a run that died during the
//! hold warms again next time.

use std::sync::OnceLock;

use super::blobs;
use crate::sampler;

const STATE_FILE: &str = "sampler-state.txt";

/// Whether variant warming is on (`SENTINEL_VARIANT_WARMING`, default on).
fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_switch(std::env::var("SENTINEL_VARIANT_WARMING").ok().as_deref());
        tracing::info!(on, "pipelines: sampler-change warming (SENTINEL_VARIANT_WARMING)");
        on
    })
}

fn parse_switch(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

/// Whether a hold must warm the listed pipelines again: the last completed
/// hold wrote a different least anisotropy. With none written (the first
/// start of a build with this file) nothing says it changed, and a `drawn`
/// hold stays one.
fn warming_needed(stored: Option<u32>, current: u32) -> bool {
    stored.is_some_and(|stored| stored != current)
}

/// Whether this run must hold the title for every listed pipeline even
/// with a `drawn` hold, queued drawn first.
pub(crate) fn variant_warming() -> bool {
    static WARMING: OnceLock<bool> = OnceLock::new();
    *WARMING.get_or_init(|| {
        if !enabled() {
            return false;
        }
        let Some(dir) = blobs::dir() else {
            return false;
        };
        let stored = std::fs::read_to_string(dir.join(STATE_FILE))
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok());
        let current = sampler::least_anisotropy();
        let needed = warming_needed(stored, current);
        if needed {
            tracing::info!(
                stored = ?stored,
                current,
                "pipelines: least anisotropy changed since the last completed hold; every listed pipeline is made \
                 before the title gets its input, drawn ones first (SENTINEL_VARIANT_WARMING)"
            );
        }
        needed
    })
}

/// The hold completed: remember the least anisotropy its blobs were made
/// with.
pub(crate) fn hold_done() {
    if !enabled() {
        return;
    }
    let Some(dir) = blobs::dir() else {
        return;
    };
    let current = sampler::least_anisotropy();
    if let Err(e) = std::fs::write(dir.join(STATE_FILE), format!("{current}\n")) {
        tracing::warn!(error = %e, "pipelines: sampler state not written");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::host::GraphicsState;

    #[test]
    fn switch_parses_off_values() {
        assert!(parse_switch(None));
        assert!(parse_switch(Some("1")));
        assert!(parse_switch(Some("on")));
        for off in ["0", "off", "false", "no", " OFF "] {
            assert!(!parse_switch(Some(off)));
        }
    }

    #[test]
    fn warming_is_needed_for_a_changed_anisotropy() {
        assert!(!warming_needed(None, 16));
        assert!(warming_needed(Some(8), 16));
        assert!(warming_needed(Some(16), 1));
        assert!(!warming_needed(Some(16), 16));
        assert!(!warming_needed(Some(1), 1));
    }

    #[test]
    fn sampler_override_changes_the_blob_name_but_not_the_title_key() {
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        use windows::Win32::Graphics::Direct3D12::*;

        let root = |anisotropy: u32| -> Vec<u8> {
            let sampler = D3D12_STATIC_SAMPLER_DESC {
                Filter: D3D12_FILTER(0x55),
                AddressU: D3D12_TEXTURE_ADDRESS_MODE(1),
                AddressV: D3D12_TEXTURE_ADDRESS_MODE(1),
                AddressW: D3D12_TEXTURE_ADDRESS_MODE(1),
                MipLODBias: 0.0,
                MaxAnisotropy: anisotropy,
                ComparisonFunc: D3D12_COMPARISON_FUNC(1),
                BorderColor: D3D12_STATIC_BORDER_COLOR(0),
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
                ShaderRegister: 0,
                RegisterSpace: 0,
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            };
            let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
                Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
                Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                    Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                        NumParameters: 0,
                        pParameters: std::ptr::null(),
                        NumStaticSamplers: 1,
                        pStaticSamplers: &sampler,
                        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
                    },
                },
            };
            let mut blob: Option<ID3DBlob> = None;
            let mut error: Option<ID3DBlob> = None;
            // SAFETY: the description points at live data; the blob is copied before release.
            unsafe {
                D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut error))
                    .expect("root signature serializes");
                let blob = blob.expect("root signature blob");
                std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
                    .to_vec()
            }
        };
        let g = GraphicsState::default();
        let shaders = [("mesh", "0123456789abcdef"), ("pixel", "fedcba9876543210")];
        let key = super::super::make::key_of(shaders.iter().copied(), Some(&g));
        // The key lists the pipeline the same whatever the sampler state.
        assert_eq!(
            key,
            super::super::make::key_of(shaders.iter().copied(), Some(&g))
        );
        // The root signature carries MaxAnisotropy, so the blob name changes.
        let code: &[u8] = b"dxil";
        let name = |anisotropy| {
            blobs::name(
                "mesh triangles",
                &root(anisotropy),
                &[code, code],
                &g.describe(),
            )
        };
        assert_ne!(name(4), name(16));
    }
}
