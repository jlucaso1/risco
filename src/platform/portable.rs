#[path = "shared.rs"]
mod shared;
#[cfg(feature = "mesh3d")]
use shared::validate_mesh_layers;
#[cfg(feature = "vulkan-host")]
#[path = "vulkan/mod.rs"]
mod vulkan;
#[cfg(feature = "vulkan-host")]
pub(crate) use vulkan::RetainedUpload;
#[cfg(feature = "vulkan-host")]
#[path = "host.rs"]
mod host;
#[cfg(feature = "vulkan-host")]
pub use host::{CallingConvention, VulkanRenderer, VulkanTarget};

#[cfg(all(
    feature = "metal-host",
    not(all(feature = "window", target_os = "macos"))
))]
#[path = "macos/host_only.rs"]
mod macos;
#[cfg(feature = "metal-host")]
pub use macos::{MetalRenderer, MetalTarget};
