// Vulkan 1.4.363 header subset for the Linux x86-64 ABI. The size and alignment
// assertions come from libclang. Every field admits zero. Defaults also set sType.
use std::ffi::{c_char, c_void};

pub const NOT_READY: i32 = 1;
pub const SUCCESS: i32 = 0;
pub const INCOMPLETE: i32 = 5;
pub const SUBOPTIMAL: i32 = 1000001003;
pub const ERROR_OUT_OF_DATE: i32 = -1000001004;
pub const QUEUE_GRAPHICS_BIT: u32 = 1;
pub const FORMAT_B8G8R8A8_UNORM: u32 = 44;
pub const FORMAT_R8G8B8A8_UNORM: u32 = 37;
pub const FORMAT_A2B10G10R10_UNORM_PACK32: u32 = 64;
pub const FORMAT_A2R10G10B10_UNORM_PACK32: u32 = 58;
pub const COLOR_SPACE_SRGB_NONLINEAR: u32 = 0;
pub const PRESENT_MODE_FIFO: u32 = 2;
pub const PRESENT_MODE_MAILBOX: u32 = 1;
pub const COMPOSITE_ALPHA_OPAQUE_BIT: u32 = 1;
pub const COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT: u32 = 2;
pub const IMAGE_USAGE_COLOR_ATTACHMENT_BIT: u32 = 16;
#[cfg(test)]
pub const IMAGE_USAGE_TRANSFER_SRC_BIT: u32 = 1;
pub const IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT: u32 = 32;
pub const FORMAT_D16_UNORM: u32 = 124;
pub const FORMAT_R32G32B32_SFLOAT: u32 = 106;
pub const IMAGE_LAYOUT_UNDEFINED: u32 = 0;
pub const IMAGE_LAYOUT_PRESENT_SRC: u32 = 1000001002;
pub const IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL: u32 = 2;
pub const IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL: u32 = 3;
#[cfg(test)]
pub const IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL: u32 = 6;
pub const ATTACHMENT_LOAD_OP_CLEAR: u32 = 1;
pub const ATTACHMENT_STORE_OP_STORE: u32 = 0;
pub const ATTACHMENT_STORE_OP_DONT_CARE: u32 = 1;
pub const ATTACHMENT_LOAD_OP_DONT_CARE: u32 = 2;
pub const PIPELINE_BIND_POINT_GRAPHICS: u32 = 0;
pub const PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT: u32 = 1024;
pub const PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT: u32 = 256;
pub const PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT: u32 = 512;
#[cfg(test)]
pub const PIPELINE_STAGE_TRANSFER_BIT: u32 = 4096;
#[cfg(test)]
pub const PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT: u32 = 8192;
pub const ACCESS_COLOR_ATTACHMENT_WRITE_BIT: u32 = 256;
pub const ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT: u32 = 1024;
pub const ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT: u32 = 512;
#[cfg(test)]
pub const ACCESS_TRANSFER_READ_BIT: u32 = 2048;
#[cfg(test)]
pub const ACCESS_TRANSFER_WRITE_BIT: u32 = 4096;
#[cfg(test)]
pub const ACCESS_HOST_READ_BIT: u32 = 8192;
#[cfg(test)]
pub const PIPELINE_STAGE_HOST_BIT: u32 = 16384;
pub const SHADER_STAGE_VERTEX_BIT: u32 = 1;
pub const SHADER_STAGE_FRAGMENT_BIT: u32 = 16;
pub const PRIMITIVE_TOPOLOGY_TRIANGLE_LIST: u32 = 3;
pub const SAMPLE_COUNT_1_BIT: u32 = 1;
pub const COMPARE_OP_LESS: u32 = 1;
pub const BLEND_FACTOR_SRC_ALPHA: u32 = 6;
pub const BLEND_FACTOR_ONE_MINUS_SRC_ALPHA: u32 = 7;
pub const IMAGE_VIEW_TYPE_2D: u32 = 1;
pub const IMAGE_TYPE_2D: u32 = 1;
pub const IMAGE_ASPECT_COLOR_BIT: u32 = 1;
pub const IMAGE_ASPECT_DEPTH_BIT: u32 = 2;
pub const MEMORY_PROPERTY_DEVICE_LOCAL_BIT: u32 = 1;
pub const MEMORY_PROPERTY_HOST_VISIBLE_BIT: u32 = 2;
pub const MEMORY_PROPERTY_HOST_COHERENT_BIT: u32 = 4;
pub const BUFFER_USAGE_VERTEX_BUFFER_BIT: u32 = 128;
#[cfg(test)]
pub const BUFFER_USAGE_TRANSFER_DST_BIT: u32 = 2;
pub const FENCE_CREATE_SIGNALED_BIT: u32 = 1;
pub const COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT: u32 = 2;
pub const COMMAND_BUFFER_LEVEL_PRIMARY: u32 = 0;
pub const SUBPASS_CONTENTS_INLINE: u32 = 0;

macro_rules! handles {
    ($($name:ident),* $(,)?) => {$(
        #[derive(Clone,Copy,Default,PartialEq,Eq)]
        #[repr(transparent)]
        pub struct $name(pub *mut c_void);
    )*};
}

macro_rules! zero_default {
    ($name:ident $(, $field:ident = $value:literal)?) => {
        impl Default for $name {
            fn default()->Self {
                // SAFETY: These C structs contain only numbers, raw pointers and zeroable aggregates.
                Self { $($field:$value,)? ..unsafe {std::mem::zeroed()} }
            }
        }
    };
}

macro_rules! layout {
    ($name:ident,$size:literal,$align:literal) => {
        const _: () = assert!(size_of::<$name>() == $size && align_of::<$name>() == $align);
    };
}

handles!(
    Buffer,
    CommandBuffer,
    CommandPool,
    DescriptorSetLayout,
    Device,
    DeviceMemory,
    Fence,
    Framebuffer,
    Image,
    ImageView,
    Instance,
    PhysicalDevice,
    Pipeline,
    PipelineCache,
    PipelineLayout,
    Queue,
    RenderPass,
    Semaphore,
    ShaderModule,
    Surface,
    Swapchain
);
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InstanceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub p_application_info: *const ApplicationInfo,
    pub enabled_layer_count: u32,
    pub pp_enabled_layer_names: *const *const c_char,
    pub enabled_extension_count: u32,
    pub pp_enabled_extension_names: *const *const c_char,
}
zero_default!(InstanceCreateInfo, s_type = 1);
layout!(InstanceCreateInfo, 64, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ApplicationInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub p_application_name: *const c_char,
    pub application_version: u32,
    pub p_engine_name: *const c_char,
    pub engine_version: u32,
    pub api_version: u32,
}
layout!(ApplicationInfo, 48, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PhysicalDeviceProperties {
    pub api_version: u32,
    pub driver_version: u32,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: u32,
    pub device_name: [c_char; 256],
    pub pipeline_cache_uuid: [u8; 16],
    pub limits: [u64; 63],
    pub sparse_properties: [u32; 5],
}
zero_default!(PhysicalDeviceProperties);
layout!(PhysicalDeviceProperties, 824, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PhysicalDeviceMemoryProperties {
    pub memory_type_count: u32,
    pub memory_types: [MemoryType; 32],
    pub memory_heap_count: u32,
    pub memory_heaps: [MemoryHeap; 16],
}
layout!(PhysicalDeviceMemoryProperties, 520, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemoryType {
    pub property_flags: u32,
    pub heap_index: u32,
}
layout!(MemoryType, 8, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemoryHeap {
    pub size: u64,
    pub flags: u32,
}
layout!(MemoryHeap, 16, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct QueueFamilyProperties {
    pub queue_flags: u32,
    pub queue_count: u32,
    pub timestamp_valid_bits: u32,
    pub min_image_transfer_granularity: Extent3D,
}
layout!(QueueFamilyProperties, 24, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Extent3D {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}
layout!(Extent3D, 12, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DeviceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub queue_create_info_count: u32,
    pub p_queue_create_infos: *const DeviceQueueCreateInfo,
    pub enabled_layer_count: u32,
    pub pp_enabled_layer_names: *const *const c_char,
    pub enabled_extension_count: u32,
    pub pp_enabled_extension_names: *const *const c_char,
    pub p_enabled_features: *const c_void,
}
zero_default!(DeviceCreateInfo, s_type = 3);
layout!(DeviceCreateInfo, 72, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DeviceQueueCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub queue_family_index: u32,
    pub queue_count: u32,
    pub p_queue_priorities: *const f32,
}
zero_default!(DeviceQueueCreateInfo, s_type = 2);
layout!(DeviceQueueCreateInfo, 40, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WaylandSurfaceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub display: *mut c_void,
    pub surface: *mut c_void,
}
zero_default!(WaylandSurfaceCreateInfo, s_type = 1000006000);
layout!(WaylandSurfaceCreateInfo, 40, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SurfaceFormat {
    pub format: u32,
    pub color_space: u32,
}
layout!(SurfaceFormat, 8, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SurfaceCapabilities {
    pub min_image_count: u32,
    pub max_image_count: u32,
    pub current_extent: Extent2D,
    pub min_image_extent: Extent2D,
    pub max_image_extent: Extent2D,
    pub max_image_array_layers: u32,
    pub supported_transforms: u32,
    pub current_transform: u32,
    pub supported_composite_alpha: u32,
    pub supported_usage_flags: u32,
}
layout!(SurfaceCapabilities, 52, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Extent2D {
    pub width: u32,
    pub height: u32,
}
layout!(Extent2D, 8, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ExtensionProperties {
    pub extension_name: [c_char; 256],
    pub spec_version: u32,
}
zero_default!(ExtensionProperties);
layout!(ExtensionProperties, 260, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SwapchainCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub surface: Surface,
    pub min_image_count: u32,
    pub image_format: u32,
    pub image_color_space: u32,
    pub image_extent: Extent2D,
    pub image_array_layers: u32,
    pub image_usage: u32,
    pub image_sharing_mode: u32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
    pub pre_transform: u32,
    pub composite_alpha: u32,
    pub present_mode: u32,
    pub clipped: u32,
    pub old_swapchain: Swapchain,
}
zero_default!(SwapchainCreateInfo, s_type = 1000001000);
layout!(SwapchainCreateInfo, 104, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PresentInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_count: u32,
    pub p_wait_semaphores: *const Semaphore,
    pub swapchain_count: u32,
    pub p_swapchains: *const Swapchain,
    pub p_image_indices: *const u32,
    pub p_results: *mut i32,
}
zero_default!(PresentInfo, s_type = 1000001001);
layout!(PresentInfo, 64, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RenderPassCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub attachment_count: u32,
    pub p_attachments: *const AttachmentDescription,
    pub subpass_count: u32,
    pub p_subpasses: *const SubpassDescription,
    pub dependency_count: u32,
    pub p_dependencies: *const SubpassDependency,
}
zero_default!(RenderPassCreateInfo, s_type = 38);
layout!(RenderPassCreateInfo, 64, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AttachmentDescription {
    pub flags: u32,
    pub format: u32,
    pub samples: u32,
    pub load_op: u32,
    pub store_op: u32,
    pub stencil_load_op: u32,
    pub stencil_store_op: u32,
    pub initial_layout: u32,
    pub final_layout: u32,
}
layout!(AttachmentDescription, 36, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SubpassDescription {
    pub flags: u32,
    pub pipeline_bind_point: u32,
    pub input_attachment_count: u32,
    pub p_input_attachments: *const AttachmentReference,
    pub color_attachment_count: u32,
    pub p_color_attachments: *const AttachmentReference,
    pub p_resolve_attachments: *const AttachmentReference,
    pub p_depth_stencil_attachment: *const AttachmentReference,
    pub preserve_attachment_count: u32,
    pub p_preserve_attachments: *const u32,
}
layout!(SubpassDescription, 72, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AttachmentReference {
    pub attachment: u32,
    pub layout: u32,
}
layout!(AttachmentReference, 8, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SubpassDependency {
    pub src_subpass: u32,
    pub dst_subpass: u32,
    pub src_stage_mask: u32,
    pub dst_stage_mask: u32,
    pub src_access_mask: u32,
    pub dst_access_mask: u32,
    pub dependency_flags: u32,
}
layout!(SubpassDependency, 28, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShaderModuleCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub code_size: usize,
    pub p_code: *const u32,
}
zero_default!(ShaderModuleCreateInfo, s_type = 16);
layout!(ShaderModuleCreateInfo, 40, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineLayoutCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub set_layout_count: u32,
    pub p_set_layouts: *const DescriptorSetLayout,
    pub push_constant_range_count: u32,
    pub p_push_constant_ranges: *const PushConstantRange,
}
zero_default!(PipelineLayoutCreateInfo, s_type = 30);
layout!(PipelineLayoutCreateInfo, 48, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PushConstantRange {
    pub stage_flags: u32,
    pub offset: u32,
    pub size: u32,
}
layout!(PushConstantRange, 12, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GraphicsPipelineCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub stage_count: u32,
    pub p_stages: *const PipelineShaderStageCreateInfo,
    pub p_vertex_input_state: *const PipelineVertexInputStateCreateInfo,
    pub p_input_assembly_state: *const PipelineInputAssemblyStateCreateInfo,
    pub p_tessellation_state: *const c_void,
    pub p_viewport_state: *const PipelineViewportStateCreateInfo,
    pub p_rasterization_state: *const PipelineRasterizationStateCreateInfo,
    pub p_multisample_state: *const PipelineMultisampleStateCreateInfo,
    pub p_depth_stencil_state: *const PipelineDepthStencilStateCreateInfo,
    pub p_color_blend_state: *const PipelineColorBlendStateCreateInfo,
    pub p_dynamic_state: *const c_void,
    pub layout: PipelineLayout,
    pub render_pass: RenderPass,
    pub subpass: u32,
    pub base_pipeline_handle: Pipeline,
    pub base_pipeline_index: i32,
}
zero_default!(GraphicsPipelineCreateInfo, s_type = 28);
layout!(GraphicsPipelineCreateInfo, 144, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineShaderStageCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub stage: u32,
    pub module: ShaderModule,
    pub p_name: *const c_char,
    pub p_specialization_info: *const c_void,
}
zero_default!(PipelineShaderStageCreateInfo, s_type = 18);
layout!(PipelineShaderStageCreateInfo, 48, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineVertexInputStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub vertex_binding_description_count: u32,
    pub p_vertex_binding_descriptions: *const VertexInputBindingDescription,
    pub vertex_attribute_description_count: u32,
    pub p_vertex_attribute_descriptions: *const VertexInputAttributeDescription,
}
zero_default!(PipelineVertexInputStateCreateInfo, s_type = 19);
layout!(PipelineVertexInputStateCreateInfo, 48, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VertexInputBindingDescription {
    pub binding: u32,
    pub stride: u32,
    pub input_rate: u32,
}
layout!(VertexInputBindingDescription, 12, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VertexInputAttributeDescription {
    pub location: u32,
    pub binding: u32,
    pub format: u32,
    pub offset: u32,
}
layout!(VertexInputAttributeDescription, 16, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineInputAssemblyStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub topology: u32,
    pub primitive_restart_enable: u32,
}
zero_default!(PipelineInputAssemblyStateCreateInfo, s_type = 20);
layout!(PipelineInputAssemblyStateCreateInfo, 32, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineViewportStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub viewport_count: u32,
    pub p_viewports: *const Viewport,
    pub scissor_count: u32,
    pub p_scissors: *const Rect2D,
}
zero_default!(PipelineViewportStateCreateInfo, s_type = 22);
layout!(PipelineViewportStateCreateInfo, 48, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}
layout!(Viewport, 24, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Rect2D {
    pub offset: Offset2D,
    pub extent: Extent2D,
}
layout!(Rect2D, 16, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Offset2D {
    pub x: i32,
    pub y: i32,
}
layout!(Offset2D, 8, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineRasterizationStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub depth_clamp_enable: u32,
    pub rasterizer_discard_enable: u32,
    pub polygon_mode: u32,
    pub cull_mode: u32,
    pub front_face: u32,
    pub depth_bias_enable: u32,
    pub depth_bias_constant_factor: f32,
    pub depth_bias_clamp: f32,
    pub depth_bias_slope_factor: f32,
    pub line_width: f32,
}
zero_default!(PipelineRasterizationStateCreateInfo, s_type = 23);
layout!(PipelineRasterizationStateCreateInfo, 64, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineMultisampleStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub rasterization_samples: u32,
    pub sample_shading_enable: u32,
    pub min_sample_shading: f32,
    pub p_sample_mask: *const u32,
    pub alpha_to_coverage_enable: u32,
    pub alpha_to_one_enable: u32,
}
zero_default!(PipelineMultisampleStateCreateInfo, s_type = 24);
layout!(PipelineMultisampleStateCreateInfo, 48, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineDepthStencilStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub depth_test_enable: u32,
    pub depth_write_enable: u32,
    pub depth_compare_op: u32,
    pub depth_bounds_test_enable: u32,
    pub stencil_test_enable: u32,
    pub front: StencilOpState,
    pub back: StencilOpState,
    pub min_depth_bounds: f32,
    pub max_depth_bounds: f32,
}
zero_default!(PipelineDepthStencilStateCreateInfo, s_type = 25);
layout!(PipelineDepthStencilStateCreateInfo, 104, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct StencilOpState {
    pub fail_op: u32,
    pub pass_op: u32,
    pub depth_fail_op: u32,
    pub compare_op: u32,
    pub compare_mask: u32,
    pub write_mask: u32,
    pub reference: u32,
}
layout!(StencilOpState, 28, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PipelineColorBlendStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub logic_op_enable: u32,
    pub logic_op: u32,
    pub attachment_count: u32,
    pub p_attachments: *const PipelineColorBlendAttachmentState,
    pub blend_constants: [f32; 4],
}
zero_default!(PipelineColorBlendStateCreateInfo, s_type = 26);
layout!(PipelineColorBlendStateCreateInfo, 56, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PipelineColorBlendAttachmentState {
    pub blend_enable: u32,
    pub src_color_blend_factor: u32,
    pub dst_color_blend_factor: u32,
    pub color_blend_op: u32,
    pub src_alpha_blend_factor: u32,
    pub dst_alpha_blend_factor: u32,
    pub alpha_blend_op: u32,
    pub color_write_mask: u32,
}
layout!(PipelineColorBlendAttachmentState, 32, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImageCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub image_type: u32,
    pub format: u32,
    pub extent: Extent3D,
    pub mip_levels: u32,
    pub array_layers: u32,
    pub samples: u32,
    pub tiling: u32,
    pub usage: u32,
    pub sharing_mode: u32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
    pub initial_layout: u32,
}
zero_default!(ImageCreateInfo, s_type = 14);
layout!(ImageCreateInfo, 88, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemoryRequirements {
    pub size: u64,
    pub alignment: u64,
    pub memory_type_bits: u32,
}
layout!(MemoryRequirements, 24, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub allocation_size: u64,
    pub memory_type_index: u32,
}
zero_default!(MemoryAllocateInfo, s_type = 5);
layout!(MemoryAllocateInfo, 32, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImageViewCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub image: Image,
    pub view_type: u32,
    pub format: u32,
    pub components: ComponentMapping,
    pub subresource_range: ImageSubresourceRange,
}
zero_default!(ImageViewCreateInfo, s_type = 15);
layout!(ImageViewCreateInfo, 80, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ComponentMapping {
    pub r: u32,
    pub g: u32,
    pub b: u32,
    pub a: u32,
}
layout!(ComponentMapping, 16, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ImageSubresourceRange {
    pub aspect_mask: u32,
    pub base_mip_level: u32,
    pub level_count: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
}
layout!(ImageSubresourceRange, 20, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FramebufferCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub render_pass: RenderPass,
    pub attachment_count: u32,
    pub p_attachments: *const ImageView,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
}
zero_default!(FramebufferCreateInfo, s_type = 37);
layout!(FramebufferCreateInfo, 64, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BufferCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub size: u64,
    pub usage: u32,
    pub sharing_mode: u32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
}
zero_default!(BufferCreateInfo, s_type = 12);
layout!(BufferCreateInfo, 56, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FenceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
}
zero_default!(FenceCreateInfo, s_type = 8);
layout!(FenceCreateInfo, 24, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SemaphoreCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
}
zero_default!(SemaphoreCreateInfo, s_type = 9);
layout!(SemaphoreCreateInfo, 24, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CommandPoolCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub queue_family_index: u32,
}
zero_default!(CommandPoolCreateInfo, s_type = 39);
layout!(CommandPoolCreateInfo, 24, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CommandBufferAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub command_pool: CommandPool,
    pub level: u32,
    pub command_buffer_count: u32,
}
zero_default!(CommandBufferAllocateInfo, s_type = 40);
layout!(CommandBufferAllocateInfo, 32, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CommandBufferBeginInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub p_inheritance_info: *const CommandBufferInheritanceInfo,
}
zero_default!(CommandBufferBeginInfo, s_type = 42);
layout!(CommandBufferBeginInfo, 32, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CommandBufferInheritanceInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub render_pass: RenderPass,
    pub subpass: u32,
    pub framebuffer: Framebuffer,
    pub occlusion_query_enable: u32,
    pub query_flags: u32,
    pub pipeline_statistics: u32,
}
zero_default!(CommandBufferInheritanceInfo, s_type = 41);
layout!(CommandBufferInheritanceInfo, 56, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RenderPassBeginInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub render_pass: RenderPass,
    pub framebuffer: Framebuffer,
    pub render_area: Rect2D,
    pub clear_value_count: u32,
    pub p_clear_values: *const [f32; 4],
}
zero_default!(RenderPassBeginInfo, s_type = 43);
layout!(RenderPassBeginInfo, 64, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SubmitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_count: u32,
    pub p_wait_semaphores: *const Semaphore,
    pub p_wait_dst_stage_mask: *const u32,
    pub command_buffer_count: u32,
    pub p_command_buffers: *const CommandBuffer,
    pub signal_semaphore_count: u32,
    pub p_signal_semaphores: *const Semaphore,
}
zero_default!(SubmitInfo, s_type = 4);
layout!(SubmitInfo, 72, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BufferImageCopy {
    pub buffer_offset: u64,
    pub buffer_row_length: u32,
    pub buffer_image_height: u32,
    pub image_subresource: ImageSubresourceLayers,
    pub image_offset: Offset3D,
    pub image_extent: Extent3D,
}
layout!(BufferImageCopy, 56, 8);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ImageSubresourceLayers {
    pub aspect_mask: u32,
    pub mip_level: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
}
layout!(ImageSubresourceLayers, 16, 4);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Offset3D {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}
layout!(Offset3D, 12, 4);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryBarrier {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_access_mask: u32,
    pub dst_access_mask: u32,
}
zero_default!(MemoryBarrier, s_type = 46);
layout!(MemoryBarrier, 24, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImageMemoryBarrier {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_access_mask: u32,
    pub dst_access_mask: u32,
    pub old_layout: u32,
    pub new_layout: u32,
    pub src_queue_family_index: u32,
    pub dst_queue_family_index: u32,
    pub image: Image,
    pub subresource_range: ImageSubresourceRange,
}
zero_default!(ImageMemoryBarrier, s_type = 45);
layout!(ImageMemoryBarrier, 72, 8);

#[link(name = "vulkan")]
unsafe extern "C" {
    #[link_name = "vkCreateInstance"]
    pub fn create_instance(
        p_create_info: *const InstanceCreateInfo,
        p_allocator: *const c_void,
        p_instance: *mut Instance,
    ) -> i32;
    #[link_name = "vkDestroyInstance"]
    pub fn destroy_instance(instance: Instance, p_allocator: *const c_void);
    #[link_name = "vkEnumeratePhysicalDevices"]
    pub fn enumerate_physical_devices(
        instance: Instance,
        p_physical_device_count: *mut u32,
        p_physical_devices: *mut PhysicalDevice,
    ) -> i32;
    #[link_name = "vkGetPhysicalDeviceProperties"]
    pub fn get_physical_device_properties(
        physical_device: PhysicalDevice,
        p_properties: *mut PhysicalDeviceProperties,
    );
    #[link_name = "vkGetPhysicalDeviceMemoryProperties"]
    pub fn get_physical_device_memory_properties(
        physical_device: PhysicalDevice,
        p_memory_properties: *mut PhysicalDeviceMemoryProperties,
    );
    #[link_name = "vkGetPhysicalDeviceQueueFamilyProperties"]
    pub fn get_physical_device_queue_family_properties(
        physical_device: PhysicalDevice,
        p_queue_family_property_count: *mut u32,
        p_queue_family_properties: *mut QueueFamilyProperties,
    );
    #[link_name = "vkCreateDevice"]
    pub fn create_device(
        physical_device: PhysicalDevice,
        p_create_info: *const DeviceCreateInfo,
        p_allocator: *const c_void,
        p_device: *mut Device,
    ) -> i32;
    #[link_name = "vkDestroyDevice"]
    pub fn destroy_device(device: Device, p_allocator: *const c_void);
    #[link_name = "vkGetDeviceQueue"]
    pub fn get_device_queue(
        device: Device,
        queue_family_index: u32,
        queue_index: u32,
        p_queue: *mut Queue,
    );
    #[link_name = "vkDeviceWaitIdle"]
    pub fn device_wait_idle(device: Device) -> i32;
    #[link_name = "vkCreateWaylandSurfaceKHR"]
    pub fn create_wayland_surface(
        instance: Instance,
        p_create_info: *const WaylandSurfaceCreateInfo,
        p_allocator: *const c_void,
        p_surface: *mut Surface,
    ) -> i32;
    #[link_name = "vkDestroySurfaceKHR"]
    pub fn destroy_surface(instance: Instance, surface: Surface, p_allocator: *const c_void);
    #[link_name = "vkGetPhysicalDeviceSurfaceSupportKHR"]
    pub fn get_physical_device_surface_support(
        physical_device: PhysicalDevice,
        queue_family_index: u32,
        surface: Surface,
        p_supported: *mut u32,
    ) -> i32;
    #[link_name = "vkGetPhysicalDeviceSurfaceFormatsKHR"]
    pub fn get_physical_device_surface_formats(
        physical_device: PhysicalDevice,
        surface: Surface,
        p_surface_format_count: *mut u32,
        p_surface_formats: *mut SurfaceFormat,
    ) -> i32;
    #[link_name = "vkGetPhysicalDeviceSurfaceCapabilitiesKHR"]
    pub fn get_physical_device_surface_capabilities(
        physical_device: PhysicalDevice,
        surface: Surface,
        p_surface_capabilities: *mut SurfaceCapabilities,
    ) -> i32;
    #[link_name = "vkGetPhysicalDeviceSurfacePresentModesKHR"]
    pub fn get_physical_device_surface_present_modes(
        physical_device: PhysicalDevice,
        surface: Surface,
        p_present_mode_count: *mut u32,
        p_present_modes: *mut u32,
    ) -> i32;
    #[link_name = "vkEnumerateDeviceExtensionProperties"]
    pub fn enumerate_device_extension_properties(
        physical_device: PhysicalDevice,
        p_layer_name: *const c_char,
        p_property_count: *mut u32,
        p_properties: *mut ExtensionProperties,
    ) -> i32;
    #[link_name = "vkCreateSwapchainKHR"]
    pub fn create_swapchain(
        device: Device,
        p_create_info: *const SwapchainCreateInfo,
        p_allocator: *const c_void,
        p_swapchain: *mut Swapchain,
    ) -> i32;
    #[link_name = "vkDestroySwapchainKHR"]
    pub fn destroy_swapchain(device: Device, swapchain: Swapchain, p_allocator: *const c_void);
    #[link_name = "vkGetSwapchainImagesKHR"]
    pub fn get_swapchain_images(
        device: Device,
        swapchain: Swapchain,
        p_swapchain_image_count: *mut u32,
        p_swapchain_images: *mut Image,
    ) -> i32;
    #[link_name = "vkAcquireNextImageKHR"]
    pub fn acquire_next_image(
        device: Device,
        swapchain: Swapchain,
        timeout: u64,
        semaphore: Semaphore,
        fence: Fence,
        p_image_index: *mut u32,
    ) -> i32;
    #[link_name = "vkQueuePresentKHR"]
    pub fn queue_present(queue: Queue, p_present_info: *const PresentInfo) -> i32;
    #[link_name = "vkCreateRenderPass"]
    pub fn create_render_pass(
        device: Device,
        p_create_info: *const RenderPassCreateInfo,
        p_allocator: *const c_void,
        p_render_pass: *mut RenderPass,
    ) -> i32;
    #[link_name = "vkDestroyRenderPass"]
    pub fn destroy_render_pass(device: Device, render_pass: RenderPass, p_allocator: *const c_void);
    #[link_name = "vkCreateShaderModule"]
    pub fn create_shader_module(
        device: Device,
        p_create_info: *const ShaderModuleCreateInfo,
        p_allocator: *const c_void,
        p_shader_module: *mut ShaderModule,
    ) -> i32;
    #[link_name = "vkDestroyShaderModule"]
    pub fn destroy_shader_module(
        device: Device,
        shader_module: ShaderModule,
        p_allocator: *const c_void,
    );
    #[link_name = "vkCreatePipelineLayout"]
    pub fn create_pipeline_layout(
        device: Device,
        p_create_info: *const PipelineLayoutCreateInfo,
        p_allocator: *const c_void,
        p_pipeline_layout: *mut PipelineLayout,
    ) -> i32;
    #[link_name = "vkDestroyPipelineLayout"]
    pub fn destroy_pipeline_layout(
        device: Device,
        pipeline_layout: PipelineLayout,
        p_allocator: *const c_void,
    );
    #[link_name = "vkCreateGraphicsPipelines"]
    pub fn create_graphics_pipelines(
        device: Device,
        pipeline_cache: PipelineCache,
        create_info_count: u32,
        p_create_infos: *const GraphicsPipelineCreateInfo,
        p_allocator: *const c_void,
        p_pipelines: *mut Pipeline,
    ) -> i32;
    #[link_name = "vkDestroyPipeline"]
    pub fn destroy_pipeline(device: Device, pipeline: Pipeline, p_allocator: *const c_void);
    #[link_name = "vkCreateImage"]
    pub fn create_image(
        device: Device,
        p_create_info: *const ImageCreateInfo,
        p_allocator: *const c_void,
        p_image: *mut Image,
    ) -> i32;
    #[link_name = "vkDestroyImage"]
    pub fn destroy_image(device: Device, image: Image, p_allocator: *const c_void);
    #[link_name = "vkGetImageMemoryRequirements"]
    pub fn get_image_memory_requirements(
        device: Device,
        image: Image,
        p_memory_requirements: *mut MemoryRequirements,
    );
    #[link_name = "vkAllocateMemory"]
    pub fn allocate_memory(
        device: Device,
        p_allocate_info: *const MemoryAllocateInfo,
        p_allocator: *const c_void,
        p_memory: *mut DeviceMemory,
    ) -> i32;
    #[link_name = "vkFreeMemory"]
    pub fn free_memory(device: Device, memory: DeviceMemory, p_allocator: *const c_void);
    #[link_name = "vkBindImageMemory"]
    pub fn bind_image_memory(
        device: Device,
        image: Image,
        memory: DeviceMemory,
        memory_offset: u64,
    ) -> i32;
    #[link_name = "vkCreateImageView"]
    pub fn create_image_view(
        device: Device,
        p_create_info: *const ImageViewCreateInfo,
        p_allocator: *const c_void,
        p_view: *mut ImageView,
    ) -> i32;
    #[link_name = "vkDestroyImageView"]
    pub fn destroy_image_view(device: Device, image_view: ImageView, p_allocator: *const c_void);
    #[link_name = "vkCreateFramebuffer"]
    pub fn create_framebuffer(
        device: Device,
        p_create_info: *const FramebufferCreateInfo,
        p_allocator: *const c_void,
        p_framebuffer: *mut Framebuffer,
    ) -> i32;
    #[link_name = "vkDestroyFramebuffer"]
    pub fn destroy_framebuffer(
        device: Device,
        framebuffer: Framebuffer,
        p_allocator: *const c_void,
    );
    #[link_name = "vkCreateBuffer"]
    pub fn create_buffer(
        device: Device,
        p_create_info: *const BufferCreateInfo,
        p_allocator: *const c_void,
        p_buffer: *mut Buffer,
    ) -> i32;
    #[link_name = "vkDestroyBuffer"]
    pub fn destroy_buffer(device: Device, buffer: Buffer, p_allocator: *const c_void);
    #[link_name = "vkGetBufferMemoryRequirements"]
    pub fn get_buffer_memory_requirements(
        device: Device,
        buffer: Buffer,
        p_memory_requirements: *mut MemoryRequirements,
    );
    #[link_name = "vkBindBufferMemory"]
    pub fn bind_buffer_memory(
        device: Device,
        buffer: Buffer,
        memory: DeviceMemory,
        memory_offset: u64,
    ) -> i32;
    #[link_name = "vkMapMemory"]
    pub fn map_memory(
        device: Device,
        memory: DeviceMemory,
        offset: u64,
        size: u64,
        flags: u32,
        pp_data: *mut *mut c_void,
    ) -> i32;
    #[link_name = "vkUnmapMemory"]
    pub fn unmap_memory(device: Device, memory: DeviceMemory);
    #[link_name = "vkCreateFence"]
    pub fn create_fence(
        device: Device,
        p_create_info: *const FenceCreateInfo,
        p_allocator: *const c_void,
        p_fence: *mut Fence,
    ) -> i32;
    #[link_name = "vkDestroyFence"]
    pub fn destroy_fence(device: Device, fence: Fence, p_allocator: *const c_void);
    #[link_name = "vkGetFenceStatus"]
    pub fn get_fence_status(device: Device, fence: Fence) -> i32;
    #[link_name = "vkWaitForFences"]
    pub fn wait_for_fences(
        device: Device,
        fence_count: u32,
        p_fences: *const Fence,
        wait_all: u32,
        timeout: u64,
    ) -> i32;
    #[link_name = "vkResetFences"]
    pub fn reset_fences(device: Device, fence_count: u32, p_fences: *const Fence) -> i32;
    #[link_name = "vkCreateSemaphore"]
    pub fn create_semaphore(
        device: Device,
        p_create_info: *const SemaphoreCreateInfo,
        p_allocator: *const c_void,
        p_semaphore: *mut Semaphore,
    ) -> i32;
    #[link_name = "vkDestroySemaphore"]
    pub fn destroy_semaphore(device: Device, semaphore: Semaphore, p_allocator: *const c_void);
    #[link_name = "vkCreateCommandPool"]
    pub fn create_command_pool(
        device: Device,
        p_create_info: *const CommandPoolCreateInfo,
        p_allocator: *const c_void,
        p_command_pool: *mut CommandPool,
    ) -> i32;
    #[link_name = "vkDestroyCommandPool"]
    pub fn destroy_command_pool(
        device: Device,
        command_pool: CommandPool,
        p_allocator: *const c_void,
    );
    #[link_name = "vkAllocateCommandBuffers"]
    pub fn allocate_command_buffers(
        device: Device,
        p_allocate_info: *const CommandBufferAllocateInfo,
        p_command_buffers: *mut CommandBuffer,
    ) -> i32;
    #[link_name = "vkBeginCommandBuffer"]
    pub fn begin_command_buffer(
        command_buffer: CommandBuffer,
        p_begin_info: *const CommandBufferBeginInfo,
    ) -> i32;
    #[link_name = "vkEndCommandBuffer"]
    pub fn end_command_buffer(command_buffer: CommandBuffer) -> i32;
    #[link_name = "vkCmdBeginRenderPass"]
    pub fn cmd_begin_render_pass(
        command_buffer: CommandBuffer,
        p_render_pass_begin: *const RenderPassBeginInfo,
        contents: u32,
    );
    #[link_name = "vkCmdEndRenderPass"]
    pub fn cmd_end_render_pass(command_buffer: CommandBuffer);
    #[link_name = "vkCmdBindPipeline"]
    pub fn cmd_bind_pipeline(
        command_buffer: CommandBuffer,
        pipeline_bind_point: u32,
        pipeline: Pipeline,
    );
    #[link_name = "vkCmdBindVertexBuffers"]
    pub fn cmd_bind_vertex_buffers(
        command_buffer: CommandBuffer,
        first_binding: u32,
        binding_count: u32,
        p_buffers: *const Buffer,
        p_offsets: *const u64,
    );
    #[link_name = "vkCmdDraw"]
    pub fn cmd_draw(
        command_buffer: CommandBuffer,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    );
    #[link_name = "vkCmdPushConstants"]
    pub fn cmd_push_constants(
        command_buffer: CommandBuffer,
        layout: PipelineLayout,
        stage_flags: u32,
        offset: u32,
        size: u32,
        p_values: *const c_void,
    );
    #[link_name = "vkQueueSubmit"]
    pub fn queue_submit(
        queue: Queue,
        submit_count: u32,
        p_submits: *const SubmitInfo,
        fence: Fence,
    ) -> i32;
    #[cfg(test)]
    #[link_name = "vkCmdCopyImageToBuffer"]
    pub fn cmd_copy_image_to_buffer(
        command_buffer: CommandBuffer,
        src_image: Image,
        src_image_layout: u32,
        dst_buffer: Buffer,
        region_count: u32,
        p_regions: *const BufferImageCopy,
    );
    #[cfg(test)]
    #[link_name = "vkCmdPipelineBarrier"]
    pub fn cmd_pipeline_barrier(
        command_buffer: CommandBuffer,
        src_stage_mask: u32,
        dst_stage_mask: u32,
        dependency_flags: u32,
        memory_barrier_count: u32,
        p_memory_barriers: *const MemoryBarrier,
        buffer_memory_barrier_count: u32,
        p_buffer_memory_barriers: *const c_void,
        image_memory_barrier_count: u32,
        p_image_memory_barriers: *const ImageMemoryBarrier,
    );
}
