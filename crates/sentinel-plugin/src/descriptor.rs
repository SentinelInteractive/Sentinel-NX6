use crate::Status;
use sentinel_pe::ImageInfo;
use std::path::PathBuf;
use std::sync::Arc;

pub const API_VERSION: u32 = 1;
pub const POST_PRESENT: u64 = 1 << 1;
pub const VERIFIED_TICK: u64 = 1 << 8;
pub const MINIMUM_SERVICES: u64 = POST_PRESENT | VERIFIED_TICK;

#[derive(Clone, Debug)]
pub struct TitleDescriptor {
    pub version: u32,
    pub prefix_size: u32,
    pub core_id: u64,
    pub image_id: u64,
    pub original_path: PathBuf,
    pub original_hash: [u8; 32],
    pub metadata: Arc<ImageInfo>,
}

impl TitleDescriptor {
    pub fn new(original_path: PathBuf, original_hash: [u8; 32], metadata: ImageInfo) -> Self {
        Self {
            version: API_VERSION,
            prefix_size: size_of::<Self>() as u32,
            core_id: 1,
            image_id: 1,
            original_path,
            original_hash,
            metadata: Arc::new(metadata),
        }
    }

    pub fn validate(&self, allowed_hashes: &[[u8; 32]]) -> Status {
        if self.version != API_VERSION {
            return Status::AbiMismatch;
        }
        if self.prefix_size < 8 {
            return Status::AbiMismatch;
        }
        if self.image_id == 0 {
            return Status::InvalidArgument;
        }
        if self.metadata.entry_rva == 0 || self.metadata.entry_rva >= self.metadata.size_of_image {
            return Status::InvalidArgument;
        }
        if !allowed_hashes.iter().any(|h| h == &self.original_hash) {
            return Status::BuildMismatch;
        }
        Status::Ok
    }
}
