// Vulkan 1.4.363 header subset for the Linux and Windows x86-64 ABIs. The size and alignment
// assertions come from libclang. Every field admits zero. Defaults also set sType.
use std::ffi::{c_char, c_void};

pub const NOT_READY: i32 = 1;
pub const SUCCESS: i32 = 0;
pub const INCOMPLETE: i32 = 5;
pub const SUBOPTIMAL: i32 = 1000001003;
pub const ERROR_OUT_OF_HOST_MEMORY: i32 = -1;
pub const ERROR_OUT_OF_DEVICE_MEMORY: i32 = -2;
#[cfg(feature = "mesh3d")]
pub const ERROR_MEMORY_MAP_FAILED: i32 = -5;
pub const ERROR_DEVICE_LOST: i32 = -4;
pub const ERROR_SURFACE_LOST: i32 = -1_000_000_000;
pub const ERROR_OUT_OF_DATE: i32 = -1000001004;
pub const QUEUE_GRAPHICS_BIT: u32 = 1;
pub const FORMAT_B8G8R8A8_UNORM: u32 = 44;
pub const FORMAT_R8G8B8A8_UNORM: u32 = 37;
#[cfg(all(feature = "textures", feature = "vector-font"))]
pub const FORMAT_R8_UNORM: u32 = 9;
// VkComponentSwizzle values from the Vulkan headers.
#[cfg(all(feature = "textures", feature = "vector-font"))]
pub const COMPONENT_SWIZZLE_ONE: u32 = 2;
#[cfg(all(feature = "textures", feature = "vector-font"))]
pub const COMPONENT_SWIZZLE_R: u32 = 3;
pub const FORMAT_A2B10G10R10_UNORM_PACK32: u32 = 64;
pub const FORMAT_A2R10G10B10_UNORM_PACK32: u32 = 58;
pub const COLOR_SPACE_SRGB_NONLINEAR: u32 = 0;
pub const PHYSICAL_DEVICE_TYPE_CPU: u32 = 4;
pub const PRESENT_MODE_FIFO: u32 = 2;
pub const PRESENT_MODE_MAILBOX: u32 = 1;
pub const COMPOSITE_ALPHA_OPAQUE_BIT: u32 = 1;
pub const COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT: u32 = 2;
pub const IMAGE_USAGE_COLOR_ATTACHMENT_BIT: u32 = 16;
#[cfg(test)]
pub const IMAGE_USAGE_TRANSFER_SRC_BIT: u32 = 1;
#[cfg(feature = "textures")]
pub const IMAGE_USAGE_TRANSFER_DST_BIT: u32 = 2;
#[cfg(feature = "textures")]
pub const IMAGE_USAGE_SAMPLED_BIT: u32 = 4;
#[cfg(feature = "textures")]
pub const IMAGE_TILING_OPTIMAL: u32 = 0;
#[cfg(feature = "textures")]
pub const IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL: u32 = 7;
#[cfg(feature = "textures")]
pub const IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL: u32 = 5;
#[cfg(feature = "textures")]
pub const SHARING_MODE_EXCLUSIVE: u32 = 0;
#[cfg(feature = "textures")]
pub const QUEUE_FAMILY_IGNORED: u32 = u32::MAX;
#[cfg(feature = "textures")]
pub const FILTER_LINEAR: u32 = 1;
#[cfg(feature = "textures")]
pub const SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE: u32 = 2;
#[cfg(feature = "textures")]
pub const SAMPLER_MIPMAP_MODE_LINEAR: u32 = 1;
#[cfg(feature = "textures")]
pub const BORDER_COLOR_FLOAT_TRANSPARENT_BLACK: u32 = 0;
#[cfg(feature = "textures")]
pub const DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER: u32 = 1;
#[cfg(feature = "textures")]
pub const PIPELINE_STAGE_FRAGMENT_SHADER_BIT: u32 = 128;
#[cfg(feature = "textures")]
pub const ACCESS_SHADER_READ_BIT: u32 = 32;
#[cfg(feature = "textures")]
pub const BUFFER_USAGE_TRANSFER_SRC_BIT: u32 = 1;
#[cfg(feature = "textures")]
pub const FORMAT_FEATURE_SAMPLED_IMAGE_BIT: u32 = 0x1;
#[cfg(feature = "textures")]
pub const FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT: u32 = 0x1000;
#[cfg(feature = "textures")]
pub const FORMAT_FEATURE_TRANSFER_DST_BIT: u32 = 0x8000;
pub const IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT: u32 = 32;
pub const FORMAT_D16_UNORM: u32 = 124;
pub const FORMAT_R32G32B32_SFLOAT: u32 = 106;
#[cfg(feature = "mesh3d")]
pub const FORMAT_R32G32B32A32_SFLOAT: u32 = 109;
#[cfg(feature = "textures")]
pub const FORMAT_R32G32_SFLOAT: u32 = 103;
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
#[cfg(any(test, feature = "textures"))]
pub const PIPELINE_STAGE_TRANSFER_BIT: u32 = 4096;
#[cfg(test)]
pub const PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT: u32 = 8192;
pub const ACCESS_COLOR_ATTACHMENT_WRITE_BIT: u32 = 256;
pub const ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT: u32 = 1024;
pub const ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT: u32 = 512;
#[cfg(test)]
pub const ACCESS_TRANSFER_READ_BIT: u32 = 2048;
#[cfg(any(test, feature = "textures"))]
pub const ACCESS_TRANSFER_WRITE_BIT: u32 = 4096;
#[cfg(test)]
pub const ACCESS_HOST_READ_BIT: u32 = 8192;
#[cfg(test)]
pub const PIPELINE_STAGE_HOST_BIT: u32 = 16384;
#[cfg(test)]
pub const PIPELINE_STAGE_TOP_OF_PIPE_BIT: u32 = 1;
#[cfg(test)]
pub const QUERY_TYPE_TIMESTAMP: u32 = 2;
#[cfg(test)]
pub const QUERY_RESULT_64_BIT: u32 = 1;
pub const SHADER_STAGE_VERTEX_BIT: u32 = 1;
pub const SHADER_STAGE_FRAGMENT_BIT: u32 = 16;
pub const PRIMITIVE_TOPOLOGY_TRIANGLE_LIST: u32 = 3;
pub const DYNAMIC_STATE_VIEWPORT: u32 = 0;
pub const DYNAMIC_STATE_SCISSOR: u32 = 1;
pub const SAMPLE_COUNT_1_BIT: u32 = 1;
pub const COMPARE_OP_LESS: u32 = 1;
pub const BLEND_FACTOR_ONE: u32 = 1;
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
#[cfg(feature = "mesh3d")]
pub const BUFFER_USAGE_INDEX_BUFFER_BIT: u32 = 64;
#[cfg(feature = "mesh3d")]
pub const INDEX_TYPE_UINT32: u32 = 1;
#[cfg(feature = "mesh3d")]
pub const VERTEX_INPUT_RATE_INSTANCE: u32 = 1;
#[cfg(test)]
pub const BUFFER_USAGE_TRANSFER_DST_BIT: u32 = 2;
pub const FENCE_CREATE_SIGNALED_BIT: u32 = 1;
pub const COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT: u32 = 2;
pub const COMMAND_BUFFER_LEVEL_PRIMARY: u32 = 0;
pub const SUBPASS_CONTENTS_INLINE: u32 = 0;

pub trait VkHandle: Copy {
    fn is_present(self) -> bool;
}

macro_rules! handles {
    ($($name:ident),* $(,)?) => {$(
        #[derive(Clone,Copy,Default,PartialEq,Eq)]
        #[repr(transparent)]
        pub struct $name(pub *mut c_void);
        impl VkHandle for $name {
            fn is_present(self) -> bool {
                !self.0.is_null()
            }
        }
    )*};
}

macro_rules! zero_default {
    ($name:ident) => {
        impl Default for $name {
            fn default() -> Self {
                // SAFETY: These C structs contain only numbers, raw pointers and zeroable aggregates.
                unsafe { std::mem::zeroed() }
            }
        }
    };
}

macro_rules! layout {
    ($name:ident,$size:literal,$align:literal) => {
        const _: () = assert!(size_of::<$name>() == $size && align_of::<$name>() == $align);
    };
}

macro_rules! info {
    ($name:ident, size = $size:literal, align = $align:literal, s_type = $tag:literal;
        $($field:ident: $ty:ty,)*) => {
        #[repr(C)]
        #[derive(Clone, Copy)]
        pub struct $name {
            pub s_type: u32,
            pub p_next: *const c_void,
            $(pub $field: $ty,)*
        }

        impl Default for $name {
            fn default() -> Self {
                Self {
                    s_type: $tag,
                    p_next: std::ptr::null(),
                    $($field: Default::default(),)*
                }
            }
        }
        layout!($name, $size, $align);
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
#[cfg(feature = "textures")]
handles!(DescriptorPool, DescriptorSet, Sampler);
#[cfg(test)]
handles!(QueryPool);
info! { InstanceCreateInfo, size = 64, align = 8, s_type = 1;
    flags: u32,
    p_application_info: *const ApplicationInfo,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const *const c_char,
}

info! { ApplicationInfo, size = 48, align = 8, s_type = 0;
    p_application_name: *const c_char,
    application_version: u32,
    p_engine_name: *const c_char,
    engine_version: u32,
    api_version: u32,
}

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
    pub limits: PhysicalDeviceLimits,
    pub sparse_properties: [u32; 5],
}
zero_default!(PhysicalDeviceProperties);
layout!(PhysicalDeviceProperties, 824, 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PhysicalDeviceLimits {
    // Named so the 2D offset is provable. Nothing reads the 1D value.
    #[allow(dead_code)]
    pub max_image_dimension_1d: u32,
    pub max_image_dimension_2d: u32,
    _before_timestamp: [u64; 52],
    pub timestamp_period: f32,
    _tail: [u8; 76],
}
zero_default!(PhysicalDeviceLimits);
layout!(PhysicalDeviceLimits, 504, 8);
const _: () = {
    assert!(std::mem::offset_of!(PhysicalDeviceProperties, limits) == 296);
    assert!(std::mem::offset_of!(PhysicalDeviceProperties, sparse_properties) == 800);
    assert!(std::mem::offset_of!(PhysicalDeviceLimits, max_image_dimension_1d) == 0);
    assert!(std::mem::offset_of!(PhysicalDeviceLimits, max_image_dimension_2d) == 4);
    assert!(std::mem::offset_of!(PhysicalDeviceLimits, timestamp_period) == 424);
};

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

info! { DeviceCreateInfo, size = 72, align = 8, s_type = 3;
    flags: u32,
    queue_create_info_count: u32,
    p_queue_create_infos: *const DeviceQueueCreateInfo,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const *const c_char,
    p_enabled_features: *const c_void,
}

info! { DeviceQueueCreateInfo, size = 40, align = 8, s_type = 2;
    flags: u32,
    queue_family_index: u32,
    queue_count: u32,
    p_queue_priorities: *const f32,
}

#[cfg(target_os = "linux")]
info! { WaylandSurfaceCreateInfo, size = 40, align = 8, s_type = 1000006000;
    flags: u32,
    display: *mut c_void,
    surface: *mut c_void,
}

#[cfg(target_os = "windows")]
info! { Win32SurfaceCreateInfo, size = 40, align = 8, s_type = 1000009000;
    flags: u32,
    hinstance: *mut c_void,
    hwnd: *mut c_void,
}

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

info! { SwapchainCreateInfo, size = 104, align = 8, s_type = 1000001000;
    flags: u32,
    surface: Surface,
    min_image_count: u32,
    image_format: u32,
    image_color_space: u32,
    image_extent: Extent2D,
    image_array_layers: u32,
    image_usage: u32,
    image_sharing_mode: u32,
    queue_family_index_count: u32,
    p_queue_family_indices: *const u32,
    pre_transform: u32,
    composite_alpha: u32,
    present_mode: u32,
    clipped: u32,
    old_swapchain: Swapchain,
}

info! { PresentInfo, size = 64, align = 8, s_type = 1000001001;
    wait_semaphore_count: u32,
    p_wait_semaphores: *const Semaphore,
    swapchain_count: u32,
    p_swapchains: *const Swapchain,
    p_image_indices: *const u32,
    p_results: *mut i32,
}

info! { RenderPassCreateInfo, size = 64, align = 8, s_type = 38;
    flags: u32,
    attachment_count: u32,
    p_attachments: *const AttachmentDescription,
    subpass_count: u32,
    p_subpasses: *const SubpassDescription,
    dependency_count: u32,
    p_dependencies: *const SubpassDependency,
}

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

info! { ShaderModuleCreateInfo, size = 40, align = 8, s_type = 16;
    flags: u32,
    code_size: usize,
    p_code: *const u32,
}

info! { PipelineLayoutCreateInfo, size = 48, align = 8, s_type = 30;
    flags: u32,
    set_layout_count: u32,
    p_set_layouts: *const DescriptorSetLayout,
    push_constant_range_count: u32,
    p_push_constant_ranges: *const PushConstantRange,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PushConstantRange {
    pub stage_flags: u32,
    pub offset: u32,
    pub size: u32,
}
layout!(PushConstantRange, 12, 4);

info! { GraphicsPipelineCreateInfo, size = 144, align = 8, s_type = 28;
    flags: u32,
    stage_count: u32,
    p_stages: *const PipelineShaderStageCreateInfo,
    p_vertex_input_state: *const PipelineVertexInputStateCreateInfo,
    p_input_assembly_state: *const PipelineInputAssemblyStateCreateInfo,
    p_tessellation_state: *const c_void,
    p_viewport_state: *const PipelineViewportStateCreateInfo,
    p_rasterization_state: *const PipelineRasterizationStateCreateInfo,
    p_multisample_state: *const PipelineMultisampleStateCreateInfo,
    p_depth_stencil_state: *const PipelineDepthStencilStateCreateInfo,
    p_color_blend_state: *const PipelineColorBlendStateCreateInfo,
    p_dynamic_state: *const PipelineDynamicStateCreateInfo,
    layout: PipelineLayout,
    render_pass: RenderPass,
    subpass: u32,
    base_pipeline_handle: Pipeline,
    base_pipeline_index: i32,
}

info! { PipelineShaderStageCreateInfo, size = 48, align = 8, s_type = 18;
    flags: u32,
    stage: u32,
    module: ShaderModule,
    p_name: *const c_char,
    p_specialization_info: *const c_void,
}

info! { PipelineVertexInputStateCreateInfo, size = 48, align = 8, s_type = 19;
    flags: u32,
    vertex_binding_description_count: u32,
    p_vertex_binding_descriptions: *const VertexInputBindingDescription,
    vertex_attribute_description_count: u32,
    p_vertex_attribute_descriptions: *const VertexInputAttributeDescription,
}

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

info! { PipelineInputAssemblyStateCreateInfo, size = 32, align = 8, s_type = 20;
    flags: u32,
    topology: u32,
    primitive_restart_enable: u32,
}

info! { PipelineViewportStateCreateInfo, size = 48, align = 8, s_type = 22;
    flags: u32,
    viewport_count: u32,
    p_viewports: *const Viewport,
    scissor_count: u32,
    p_scissors: *const Rect2D,
}

info! { PipelineDynamicStateCreateInfo, size = 32, align = 8, s_type = 27;
    flags: u32,
    dynamic_state_count: u32,
    p_dynamic_states: *const u32,
}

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

info! { PipelineRasterizationStateCreateInfo, size = 64, align = 8, s_type = 23;
    flags: u32,
    depth_clamp_enable: u32,
    rasterizer_discard_enable: u32,
    polygon_mode: u32,
    cull_mode: u32,
    front_face: u32,
    depth_bias_enable: u32,
    depth_bias_constant_factor: f32,
    depth_bias_clamp: f32,
    depth_bias_slope_factor: f32,
    line_width: f32,
}

info! { PipelineMultisampleStateCreateInfo, size = 48, align = 8, s_type = 24;
    flags: u32,
    rasterization_samples: u32,
    sample_shading_enable: u32,
    min_sample_shading: f32,
    p_sample_mask: *const u32,
    alpha_to_coverage_enable: u32,
    alpha_to_one_enable: u32,
}

info! { PipelineDepthStencilStateCreateInfo, size = 104, align = 8, s_type = 25;
    flags: u32,
    depth_test_enable: u32,
    depth_write_enable: u32,
    depth_compare_op: u32,
    depth_bounds_test_enable: u32,
    stencil_test_enable: u32,
    front: StencilOpState,
    back: StencilOpState,
    min_depth_bounds: f32,
    max_depth_bounds: f32,
}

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

info! { PipelineColorBlendStateCreateInfo, size = 56, align = 8, s_type = 26;
    flags: u32,
    logic_op_enable: u32,
    logic_op: u32,
    attachment_count: u32,
    p_attachments: *const PipelineColorBlendAttachmentState,
    blend_constants: [f32; 4],
}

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

info! { ImageCreateInfo, size = 88, align = 8, s_type = 14;
    flags: u32,
    image_type: u32,
    format: u32,
    extent: Extent3D,
    mip_levels: u32,
    array_layers: u32,
    samples: u32,
    tiling: u32,
    usage: u32,
    sharing_mode: u32,
    queue_family_index_count: u32,
    p_queue_family_indices: *const u32,
    initial_layout: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemoryRequirements {
    pub size: u64,
    pub alignment: u64,
    pub memory_type_bits: u32,
}
layout!(MemoryRequirements, 24, 8);

info! { MemoryAllocateInfo, size = 32, align = 8, s_type = 5;
    allocation_size: u64,
    memory_type_index: u32,
}

info! { ImageViewCreateInfo, size = 80, align = 8, s_type = 15;
    flags: u32,
    image: Image,
    view_type: u32,
    format: u32,
    components: ComponentMapping,
    subresource_range: ImageSubresourceRange,
}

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

info! { FramebufferCreateInfo, size = 64, align = 8, s_type = 37;
    flags: u32,
    render_pass: RenderPass,
    attachment_count: u32,
    p_attachments: *const ImageView,
    width: u32,
    height: u32,
    layers: u32,
}

info! { BufferCreateInfo, size = 56, align = 8, s_type = 12;
    flags: u32,
    size: u64,
    usage: u32,
    sharing_mode: u32,
    queue_family_index_count: u32,
    p_queue_family_indices: *const u32,
}

info! { FenceCreateInfo, size = 24, align = 8, s_type = 8;
    flags: u32,
}

info! { SemaphoreCreateInfo, size = 24, align = 8, s_type = 9;
    flags: u32,
}

info! { CommandPoolCreateInfo, size = 24, align = 8, s_type = 39;
    flags: u32,
    queue_family_index: u32,
}

info! { CommandBufferAllocateInfo, size = 32, align = 8, s_type = 40;
    command_pool: CommandPool,
    level: u32,
    command_buffer_count: u32,
}

info! { CommandBufferBeginInfo, size = 32, align = 8, s_type = 42;
    flags: u32,
    p_inheritance_info: *const CommandBufferInheritanceInfo,
}

info! { CommandBufferInheritanceInfo, size = 56, align = 8, s_type = 41;
    render_pass: RenderPass,
    subpass: u32,
    framebuffer: Framebuffer,
    occlusion_query_enable: u32,
    query_flags: u32,
    pipeline_statistics: u32,
}

info! { RenderPassBeginInfo, size = 64, align = 8, s_type = 43;
    render_pass: RenderPass,
    framebuffer: Framebuffer,
    render_area: Rect2D,
    clear_value_count: u32,
    p_clear_values: *const [f32; 4],
}

info! { SubmitInfo, size = 72, align = 8, s_type = 4;
    wait_semaphore_count: u32,
    p_wait_semaphores: *const Semaphore,
    p_wait_dst_stage_mask: *const u32,
    command_buffer_count: u32,
    p_command_buffers: *const CommandBuffer,
    signal_semaphore_count: u32,
    p_signal_semaphores: *const Semaphore,
}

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

info! { MemoryBarrier, size = 24, align = 8, s_type = 46;
    src_access_mask: u32,
    dst_access_mask: u32,
}

info! { ImageMemoryBarrier, size = 72, align = 8, s_type = 45;
    src_access_mask: u32,
    dst_access_mask: u32,
    old_layout: u32,
    new_layout: u32,
    src_queue_family_index: u32,
    dst_queue_family_index: u32,
    image: Image,
    subresource_range: ImageSubresourceRange,
}

#[cfg(feature = "textures")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PhysicalDeviceFormatProperties {
    pub core_features: u32,
    pub optimal_tiling_features: u32,
    pub buffer_features: u32,
}
#[cfg(feature = "textures")]
layout!(PhysicalDeviceFormatProperties, 12, 4);

#[cfg(feature = "textures")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DescriptorSetLayoutBinding {
    pub binding: u32,
    pub descriptor_type: u32,
    pub descriptor_count: u32,
    pub stage_flags: u32,
    pub p_immutable_samplers: *const c_void,
}
#[cfg(feature = "textures")]
layout!(DescriptorSetLayoutBinding, 24, 8);

#[cfg(feature = "textures")]
info! { DescriptorSetLayoutCreateInfo, size = 32, align = 8, s_type = 32;
    flags: u32,
    binding_count: u32,
    p_bindings: *const DescriptorSetLayoutBinding,
}

#[cfg(feature = "textures")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DescriptorPoolSize {
    pub descriptor_type: u32,
    pub descriptor_count: u32,
}
#[cfg(feature = "textures")]
layout!(DescriptorPoolSize, 8, 4);

#[cfg(feature = "textures")]
info! { DescriptorPoolCreateInfo, size = 40, align = 8, s_type = 33;
    flags: u32,
    max_sets: u32,
    pool_size_count: u32,
    p_pool_sizes: *const DescriptorPoolSize,
}

#[cfg(feature = "textures")]
info! { DescriptorSetAllocateInfo, size = 40, align = 8, s_type = 34;
    descriptor_pool: DescriptorPool,
    descriptor_set_count: u32,
    p_set_layouts: *const DescriptorSetLayout,
}

#[cfg(feature = "textures")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DescriptorImageInfo {
    pub sampler: Sampler,
    pub image_view: ImageView,
    pub image_layout: u32,
}
#[cfg(feature = "textures")]
layout!(DescriptorImageInfo, 24, 8);

#[cfg(feature = "textures")]
info! { WriteDescriptorSet, size = 64, align = 8, s_type = 35;
    dst_set: DescriptorSet,
    dst_binding: u32,
    dst_array_element: u32,
    descriptor_count: u32,
    descriptor_type: u32,
    p_image_info: *const DescriptorImageInfo,
    p_buffer_info: *const c_void,
    p_texel_buffer_view: *const c_void,
}

#[cfg(feature = "textures")]
info! { SamplerCreateInfo, size = 80, align = 8, s_type = 31;
    flags: u32,
    mag_filter: u32,
    min_filter: u32,
    mipmap_mode: u32,
    address_mode_u: u32,
    address_mode_v: u32,
    address_mode_w: u32,
    mip_lod_bias: f32,
    anisotropy_enable: u32,
    max_anisotropy: f32,
    compare_enable: u32,
    compare_op: u32,
    min_lod: f32,
    max_lod: f32,
    border_color: u32,
    unnormalized_coordinates: u32,
}

#[cfg(test)]
info! { QueryPoolCreateInfo, size = 32, align = 8, s_type = 11;
    flags: u32,
    query_type: u32,
    query_count: u32,
    pipeline_statistics: u32,
}

#[cfg(test)]
info! { PhysicalDeviceMemoryProperties2, size = 536, align = 8, s_type = 1000059006;
    memory_properties: PhysicalDeviceMemoryProperties,
}

#[cfg(test)]
info! { PhysicalDeviceMemoryBudgetPropertiesEXT, size = 272, align = 8, s_type = 1000237000;
    heap_budget: [u64; 16],
    heap_usage: [u64; 16],
}

#[cfg_attr(target_os = "linux", link(name = "vulkan"))]
#[cfg_attr(target_os = "windows", link(name = "vulkan-1", kind = "raw-dylib"))]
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
    #[cfg(target_os = "linux")]
    #[link_name = "vkCreateWaylandSurfaceKHR"]
    pub fn create_wayland_surface(
        instance: Instance,
        p_create_info: *const WaylandSurfaceCreateInfo,
        p_allocator: *const c_void,
        p_surface: *mut Surface,
    ) -> i32;
    #[cfg(target_os = "windows")]
    #[link_name = "vkCreateWin32SurfaceKHR"]
    pub fn create_win32_surface(
        instance: Instance,
        p_create_info: *const Win32SurfaceCreateInfo,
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
    #[cfg(feature = "textures")]
    #[link_name = "vkResetCommandBuffer"]
    pub fn reset_command_buffer(command_buffer: CommandBuffer, flags: u32) -> i32;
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
    #[link_name = "vkCmdSetViewport"]
    pub fn cmd_set_viewport(
        command_buffer: CommandBuffer,
        first_viewport: u32,
        viewport_count: u32,
        p_viewports: *const Viewport,
    );
    #[link_name = "vkCmdSetScissor"]
    pub fn cmd_set_scissor(
        command_buffer: CommandBuffer,
        first_scissor: u32,
        scissor_count: u32,
        p_scissors: *const Rect2D,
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
    #[cfg(feature = "mesh3d")]
    #[link_name = "vkCmdBindIndexBuffer"]
    pub fn cmd_bind_index_buffer(
        command_buffer: CommandBuffer,
        buffer: Buffer,
        offset: u64,
        index_type: u32,
    );
    #[cfg(feature = "mesh3d")]
    #[link_name = "vkCmdDrawIndexed"]
    pub fn cmd_draw_indexed(
        command_buffer: CommandBuffer,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        vertex_offset: i32,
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
    #[cfg(any(test, feature = "textures"))]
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
    #[cfg(feature = "textures")]
    #[link_name = "vkCreateDescriptorSetLayout"]
    pub fn create_descriptor_set_layout(
        device: Device,
        p_create_info: *const DescriptorSetLayoutCreateInfo,
        p_allocator: *const c_void,
        p_set_layout: *mut DescriptorSetLayout,
    ) -> i32;
    #[cfg(feature = "textures")]
    #[link_name = "vkDestroyDescriptorSetLayout"]
    pub fn destroy_descriptor_set_layout(
        device: Device,
        layout: DescriptorSetLayout,
        p_allocator: *const c_void,
    );
    #[cfg(feature = "textures")]
    #[link_name = "vkCreateDescriptorPool"]
    pub fn create_descriptor_pool(
        device: Device,
        p_create_info: *const DescriptorPoolCreateInfo,
        p_allocator: *const c_void,
        p_descriptor_pool: *mut DescriptorPool,
    ) -> i32;
    #[cfg(feature = "textures")]
    #[link_name = "vkDestroyDescriptorPool"]
    pub fn destroy_descriptor_pool(
        device: Device,
        descriptor_pool: DescriptorPool,
        p_allocator: *const c_void,
    );
    #[cfg(feature = "textures")]
    #[link_name = "vkAllocateDescriptorSets"]
    pub fn allocate_descriptor_sets(
        device: Device,
        p_allocate_info: *const DescriptorSetAllocateInfo,
        p_descriptor_sets: *mut DescriptorSet,
    ) -> i32;
    #[cfg(feature = "textures")]
    #[link_name = "vkUpdateDescriptorSets"]
    pub fn update_descriptor_sets(
        device: Device,
        write_descriptor_set_count: u32,
        p_descriptor_writes: *const WriteDescriptorSet,
        descriptor_copy_count: u32,
        p_descriptor_copies: *const c_void,
    );
    #[cfg(feature = "textures")]
    #[link_name = "vkCreateSampler"]
    pub fn create_sampler(
        device: Device,
        p_create_info: *const SamplerCreateInfo,
        p_allocator: *const c_void,
        p_sampler: *mut Sampler,
    ) -> i32;
    #[cfg(feature = "textures")]
    #[link_name = "vkDestroySampler"]
    pub fn destroy_sampler(device: Device, sampler: Sampler, p_allocator: *const c_void);
    #[cfg(feature = "textures")]
    #[link_name = "vkCmdBindDescriptorSets"]
    pub fn cmd_bind_descriptor_sets(
        command_buffer: CommandBuffer,
        pipeline_bind_point: u32,
        layout: PipelineLayout,
        first_set: u32,
        descriptor_set_count: u32,
        p_descriptor_sets: *const DescriptorSet,
        dynamic_offset_count: u32,
        p_dynamic_offsets: *const u32,
    );
    #[cfg(feature = "textures")]
    #[link_name = "vkCmdCopyBufferToImage"]
    pub fn cmd_copy_buffer_to_image(
        command_buffer: CommandBuffer,
        src_buffer: Buffer,
        dst_image: Image,
        dst_image_layout: u32,
        region_count: u32,
        p_regions: *const BufferImageCopy,
    );
    #[cfg(feature = "textures")]
    #[link_name = "vkGetPhysicalDeviceFormatProperties"]
    pub fn get_physical_device_format_properties(
        physical_device: PhysicalDevice,
        format: u32,
        p_format_properties: *mut PhysicalDeviceFormatProperties,
    );
    #[cfg(test)]
    #[link_name = "vkCreateQueryPool"]
    pub fn create_query_pool(
        device: Device,
        p_create_info: *const QueryPoolCreateInfo,
        p_allocator: *const c_void,
        p_query_pool: *mut QueryPool,
    ) -> i32;
    #[cfg(test)]
    #[link_name = "vkDestroyQueryPool"]
    pub fn destroy_query_pool(device: Device, query_pool: QueryPool, p_allocator: *const c_void);
    #[cfg(test)]
    #[link_name = "vkGetQueryPoolResults"]
    pub fn get_query_pool_results(
        device: Device,
        query_pool: QueryPool,
        first_query: u32,
        query_count: u32,
        data_size: usize,
        p_data: *mut c_void,
        stride: u64,
        flags: u32,
    ) -> i32;
    #[cfg(test)]
    #[link_name = "vkCmdResetQueryPool"]
    pub fn cmd_reset_query_pool(
        command_buffer: CommandBuffer,
        query_pool: QueryPool,
        first_query: u32,
        query_count: u32,
    );
    #[cfg(test)]
    #[link_name = "vkCmdWriteTimestamp"]
    pub fn cmd_write_timestamp(
        command_buffer: CommandBuffer,
        pipeline_stage: u32,
        query_pool: QueryPool,
        query: u32,
    );
    #[cfg(test)]
    #[link_name = "vkEnumerateInstanceExtensionProperties"]
    pub fn enumerate_instance_extension_properties(
        p_layer_name: *const c_char,
        p_property_count: *mut u32,
        p_properties: *mut ExtensionProperties,
    ) -> i32;
    #[cfg(test)]
    #[link_name = "vkGetInstanceProcAddr"]
    pub fn get_instance_proc_addr(
        instance: Instance,
        p_name: *const c_char,
    ) -> Option<unsafe extern "C" fn()>;
}

#[cfg(test)]
pub type GetMemoryProperties2Khr =
    unsafe extern "C" fn(PhysicalDevice, *mut PhysicalDeviceMemoryProperties2);
