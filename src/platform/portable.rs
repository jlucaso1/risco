#[path = "shared.rs"]
mod shared;
#[cfg(feature = "mesh3d")]
use shared::validate_mesh_layers;
#[path = "vulkan/mod.rs"]
mod vulkan;
pub(crate) use vulkan::RetainedUpload;
#[path = "host.rs"]
mod host;
pub use host::{CallingConvention, VulkanRenderer, VulkanTarget};
