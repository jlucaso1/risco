// Vulkan 1.4.363 header subset for the Linux and Windows x86-64 ABIs. The size and alignment
// assertions come from libclang. Every field admits zero. Defaults also set sType.
use std::ffi::{c_char, c_void};

#[cfg(any(
    feature = "textures",
    feature = "mesh3d",
    all(test, feature = "window", not(target_os = "macos"))
))]
macro_rules! consts {
    ($($name:ident: $ty:ty = $value:expr),* $(,)?) => {$(
        pub const $name: $ty = $value;
    )*};
}

pub const NOT_READY: i32 = 1;
pub const SUCCESS: i32 = 0;
pub const INCOMPLETE: i32 = 5;
pub const SUBOPTIMAL: i32 = 1000001003;
pub const ERROR_OUT_OF_HOST_MEMORY: i32 = -1;
pub const ERROR_OUT_OF_DEVICE_MEMORY: i32 = -2;
pub const ERROR_DEVICE_LOST: i32 = -4;
pub const ERROR_SURFACE_LOST: i32 = -1_000_000_000;
pub const ERROR_OUT_OF_DATE: i32 = -1000001004;
pub const QUEUE_GRAPHICS_BIT: u32 = 1;
pub const FORMAT_B8G8R8A8_UNORM: u32 = 44;
pub const FORMAT_R8G8B8A8_UNORM: u32 = 37;
#[cfg(all(
    feature = "textures",
    any(feature = "vector-font", feature = "font-atlas")
))]
pub const FORMAT_R8_UNORM: u32 = 9;
// VkComponentSwizzle values from the Vulkan headers.
#[cfg(all(
    feature = "textures",
    any(feature = "vector-font", feature = "font-atlas")
))]
pub const COMPONENT_SWIZZLE_ONE: u32 = 2;
#[cfg(all(
    feature = "textures",
    any(feature = "vector-font", feature = "font-atlas")
))]
pub const COMPONENT_SWIZZLE_R: u32 = 3;
pub const FORMAT_A2B10G10R10_UNORM_PACK32: u32 = 64;
pub const FORMAT_A2R10G10B10_UNORM_PACK32: u32 = 58;
pub const COLOR_SPACE_SRGB_NONLINEAR: u32 = 0;
pub const PHYSICAL_DEVICE_TYPE_CPU: u32 = 4;
pub const PRESENT_MODE_IMMEDIATE: u32 = 0;
pub const PRESENT_MODE_FIFO: u32 = 2;
pub const PRESENT_MODE_MAILBOX: u32 = 1;
pub const COMPOSITE_ALPHA_OPAQUE_BIT: u32 = 1;
pub const COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT: u32 = 2;
pub const IMAGE_USAGE_COLOR_ATTACHMENT_BIT: u32 = 16;
#[cfg(feature = "textures")]
consts! {
    IMAGE_USAGE_TRANSFER_DST_BIT: u32 = 2,
    IMAGE_USAGE_SAMPLED_BIT: u32 = 4,
    IMAGE_TILING_OPTIMAL: u32 = 0,
    IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL: u32 = 7,
    IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL: u32 = 5,
    SHARING_MODE_EXCLUSIVE: u32 = 0,
    QUEUE_FAMILY_IGNORED: u32 = u32::MAX,
    FILTER_LINEAR: u32 = 1,
    SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE: u32 = 2,
    SAMPLER_MIPMAP_MODE_LINEAR: u32 = 1,
    BORDER_COLOR_FLOAT_TRANSPARENT_BLACK: u32 = 0,
    DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER: u32 = 1,
    PIPELINE_STAGE_FRAGMENT_SHADER_BIT: u32 = 128,
    ACCESS_SHADER_READ_BIT: u32 = 32,
    BUFFER_USAGE_TRANSFER_SRC_BIT: u32 = 1,
    FORMAT_FEATURE_SAMPLED_IMAGE_BIT: u32 = 0x1,
    FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT: u32 = 0x1000,
    FORMAT_FEATURE_TRANSFER_DST_BIT: u32 = 0x8000,
    FORMAT_R32G32_SFLOAT: u32 = 103,
}
#[cfg(feature = "mesh3d")]
consts! {
    ERROR_MEMORY_MAP_FAILED: i32 = -5,
    FORMAT_R32G32B32A32_SFLOAT: u32 = 109,
    BUFFER_USAGE_INDEX_BUFFER_BIT: u32 = 64,
    INDEX_TYPE_UINT32: u32 = 1,
    VERTEX_INPUT_RATE_INSTANCE: u32 = 1,
}
#[cfg(all(test, feature = "window", not(target_os = "macos")))]
consts! {
    IMAGE_USAGE_TRANSFER_SRC_BIT: u32 = 1,
    IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL: u32 = 6,
    PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT: u32 = 8192,
    ACCESS_TRANSFER_READ_BIT: u32 = 2048,
    ACCESS_HOST_READ_BIT: u32 = 8192,
    PIPELINE_STAGE_HOST_BIT: u32 = 16384,
    PIPELINE_STAGE_TOP_OF_PIPE_BIT: u32 = 1,
    QUERY_TYPE_TIMESTAMP: u32 = 2,
    QUERY_RESULT_64_BIT: u32 = 1,
    BUFFER_USAGE_TRANSFER_DST_BIT: u32 = 2,
}
pub const IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT: u32 = 32;
pub const FORMAT_D16_UNORM: u32 = 124;
pub const FORMAT_R32G32B32_SFLOAT: u32 = 106;
pub const IMAGE_LAYOUT_UNDEFINED: u32 = 0;
pub const IMAGE_LAYOUT_PRESENT_SRC: u32 = 1000001002;
pub const IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL: u32 = 2;
pub const IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL: u32 = 3;
pub const ATTACHMENT_LOAD_OP_CLEAR: u32 = 1;
pub const ATTACHMENT_STORE_OP_STORE: u32 = 0;
pub const ATTACHMENT_STORE_OP_DONT_CARE: u32 = 1;
pub const ATTACHMENT_LOAD_OP_DONT_CARE: u32 = 2;
pub const PIPELINE_BIND_POINT_GRAPHICS: u32 = 0;
pub const PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT: u32 = 1024;
pub const PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT: u32 = 256;
pub const PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT: u32 = 512;
#[cfg(any(
    all(test, feature = "window", not(target_os = "macos")),
    feature = "textures"
))]
pub const PIPELINE_STAGE_TRANSFER_BIT: u32 = 4096;
pub const ACCESS_COLOR_ATTACHMENT_WRITE_BIT: u32 = 256;
pub const ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT: u32 = 1024;
pub const ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT: u32 = 512;
#[cfg(any(
    all(test, feature = "window", not(target_os = "macos")),
    feature = "textures"
))]
pub const ACCESS_TRANSFER_WRITE_BIT: u32 = 4096;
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

#[cfg(feature = "vulkan-host")]
#[derive(Clone, Copy)]
/// ABI used by every entry point supplied by the host.
pub enum CallingConvention {
    /// Target C calling convention.
    C,
    #[cfg(target_arch = "x86_64")]
    /// Microsoft x64 calling convention.
    Win64,
}

#[cfg(feature = "vulkan-host")]
std::thread_local! {
    static ACTIVE: std::cell::RefCell<Option<std::rc::Rc<Dispatch>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "vulkan-host")]
pub fn scoped<T>(api: &std::rc::Rc<Dispatch>, action: impl FnOnce() -> T) -> T {
    struct Restore(Option<std::rc::Rc<Dispatch>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.set(self.0.take());
        }
    }
    let _restore = Restore(ACTIVE.replace(Some(api.clone())));
    action()
}

#[cfg(feature = "vulkan-host")]
macro_rules! vk_fns {
    ($($( #[$attr:meta])* $name:ident = $link:literal
        ($($param:ident: $ty:ty),* $(,)?) $(-> $ret:ty)?,)*) => {
        linked! {
        mod linked {
            use super::*;
            #[cfg_attr(target_os="linux",link(name="vulkan"))]
            #[cfg_attr(target_os="windows",link(name="vulkan-1",kind="raw-dylib"))]
            unsafe extern "C" {
                $($(#[$attr])* #[link_name=$link] pub fn $name($($param:$ty),*) $(->$ret)?;)*
            }
        }

        }
        // Keep the indices and names in declaration order under the same
        // feature gates. One lookup loop serves every command signature.
        #[allow(non_camel_case_types)]
        enum Command {
            $($(#[$attr])* $name,)*
        }
        const fn command_name(bytes: &'static [u8]) -> &'static std::ffi::CStr {
            match std::ffi::CStr::from_bytes_with_nul(bytes) {
                Ok(name) => name,
                Err(_) => panic!("invalid Vulkan command name"),
            }
        }

        const COMMANDS: &[&std::ffi::CStr] = &[
            $($(#[$attr])* command_name(concat!($link, "\0").as_bytes()),)*
        ];

        pub struct Dispatch {
            abi: CallingConvention,
            commands: [std::ptr::NonNull<c_void>; COMMANDS.len()],
        }

        impl Dispatch {
            pub fn load(abi: CallingConvention, mut resolve: impl FnMut(&std::ffi::CStr) -> *mut c_void) -> Option<Self> {
                let mut commands = [std::ptr::NonNull::dangling(); COMMANDS.len()];
                for (slot, name) in commands.iter_mut().zip(COMMANDS) {
                    *slot = std::ptr::NonNull::new(resolve(name))?;
                }
                Some(Self { abi, commands })
            }
        }

        fn active(command: Command) -> Option<(CallingConvention, *mut c_void)> {
            ACTIVE.with_borrow(|active| {
                active.as_ref().map(|api| (api.abi, api.commands[command as usize].as_ptr()))
            })
        }

        $(
            $(#[$attr])*
            pub unsafe extern "C" fn $name($($param: $ty),*) $(-> $ret)? {
                let Some((abi, address)) = active(Command::$name) else {
                    // SAFETY: A native renderer uses the linked declaration with the same signature.
                    linked!(@fallback unsafe { linked::$name($($param),*) })
                };
                // SAFETY: The host supplies instance-specific addresses with this
                // ABI. The signatures come from the same list as native imports.
                unsafe {
                    match abi {
                        CallingConvention::C =>
                            std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($ty),*) $(-> $ret)?>(address)($($param),*),
                        #[cfg(target_arch = "x86_64")]
                        CallingConvention::Win64 =>
                            std::mem::transmute::<*mut c_void, unsafe extern "win64" fn($($ty),*) $(-> $ret)?>(address)($($param),*),
                    }
                }
            }
        )*
    };
}

#[cfg(not(feature = "vulkan-host"))]
macro_rules! vk_fns { ($($tokens:tt)*) => {native_fns!{$($tokens)*}}; }

linked! {
macro_rules! native_fns {
    ($($( #[$attr:meta])* $name:ident = $link:literal
        ($($param:ident: $ty:ty),* $(,)?) $(-> $ret:ty)?,)*) => {
        #[cfg_attr(target_os = "linux", link(name = "vulkan"))]
        #[cfg_attr(target_os = "windows", link(name = "vulkan-1", kind = "raw-dylib"))]
        unsafe extern "C" {
            $(
                $(#[$attr])*
                #[link_name = $link]
                pub fn $name($($param: $ty),*) $(-> $ret)?;
            )*
        }
    };
}

}

macro_rules! plain {
    ($name:ident, $size:literal, $align:literal; $($field:ident: $ty:ty,)* $(,)?) => {
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        pub struct $name {
            $(pub $field: $ty,)*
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
#[cfg(all(test, feature = "window", not(target_os = "macos")))]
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
    pub device_name: [u8; 256],
    pub pipeline_cache_uuid: [u8; 16],
    pub limits: PhysicalDeviceLimits,
    pub sparse_properties: [u32; 5],
}
impl Default for PhysicalDeviceProperties {
    fn default() -> Self {
        Self {
            api_version: 0,
            driver_version: 0,
            vendor_id: 0,
            device_id: 0,
            device_type: 0,
            device_name: [0; 256],
            pipeline_cache_uuid: [0; 16],
            limits: PhysicalDeviceLimits::default(),
            sparse_properties: [0; 5],
        }
    }
}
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
impl Default for PhysicalDeviceLimits {
    fn default() -> Self {
        Self {
            max_image_dimension_1d: 0,
            max_image_dimension_2d: 0,
            _before_timestamp: [0; 52],
            timestamp_period: 0.,
            _tail: [0; 76],
        }
    }
}
layout!(PhysicalDeviceLimits, 504, 8);
const _: () = {
    assert!(std::mem::offset_of!(PhysicalDeviceProperties, limits) == 296);
    assert!(std::mem::offset_of!(PhysicalDeviceProperties, sparse_properties) == 800);
    assert!(std::mem::offset_of!(PhysicalDeviceLimits, max_image_dimension_1d) == 0);
    assert!(std::mem::offset_of!(PhysicalDeviceLimits, max_image_dimension_2d) == 4);
    assert!(std::mem::offset_of!(PhysicalDeviceLimits, timestamp_period) == 424);
};

plain! { PhysicalDeviceMemoryProperties, 520, 8;
    memory_type_count: u32,
    memory_types: [MemoryType; 32],
    memory_heap_count: u32,
    memory_heaps: [MemoryHeap; 16],
}

plain! { MemoryType, 8, 4;
    property_flags: u32,
    heap_index: u32,
}

plain! { MemoryHeap, 16, 8;
    size: u64,
    flags: u32,
}

plain! { QueueFamilyProperties, 24, 4;
    queue_flags: u32,
    queue_count: u32,
    timestamp_valid_bits: u32,
    min_image_transfer_granularity: Extent3D,
}

plain! { Extent3D, 12, 4;
    width: u32,
    height: u32,
    depth: u32,
}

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

plain! { SurfaceFormat, 8, 4;
    format: u32,
    color_space: u32,
}

plain! { SurfaceCapabilities, 52, 4;
    min_image_count: u32,
    max_image_count: u32,
    current_extent: Extent2D,
    min_image_extent: Extent2D,
    max_image_extent: Extent2D,
    max_image_array_layers: u32,
    supported_transforms: u32,
    current_transform: u32,
    supported_composite_alpha: u32,
    supported_usage_flags: u32,
}

plain! { Extent2D, 8, 4;
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ExtensionProperties {
    pub extension_name: [u8; 256],
    pub spec_version: u32,
}
impl Default for ExtensionProperties {
    fn default() -> Self {
        Self {
            extension_name: [0; 256],
            spec_version: 0,
        }
    }
}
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

#[cfg(feature = "vulkan-damage")]
info! { PresentRegions, size = 32, align = 8, s_type = 1000084000;
    swapchain_count: u32,
    p_regions: *const PresentRegion,
}

#[cfg(feature = "vulkan-damage")]
plain! { PresentRegion, 16, 8;
    rectangle_count: u32,
    p_rectangles: *const RectLayer,
}

#[cfg(feature = "vulkan-damage")]
plain! { RectLayer, 20, 4;
    offset: Offset2D,
    extent: Extent2D,
    layer: u32,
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

plain! { AttachmentDescription, 36, 4;
    flags: u32,
    format: u32,
    samples: u32,
    load_op: u32,
    store_op: u32,
    stencil_load_op: u32,
    stencil_store_op: u32,
    initial_layout: u32,
    final_layout: u32,
}

plain! { SubpassDescription, 72, 8;
    flags: u32,
    pipeline_bind_point: u32,
    input_attachment_count: u32,
    p_input_attachments: *const AttachmentReference,
    color_attachment_count: u32,
    p_color_attachments: *const AttachmentReference,
    p_resolve_attachments: *const AttachmentReference,
    p_depth_stencil_attachment: *const AttachmentReference,
    preserve_attachment_count: u32,
    p_preserve_attachments: *const u32,
}

plain! { AttachmentReference, 8, 4;
    attachment: u32,
    layout: u32,
}

plain! { SubpassDependency, 28, 4;
    src_subpass: u32,
    dst_subpass: u32,
    src_stage_mask: u32,
    dst_stage_mask: u32,
    src_access_mask: u32,
    dst_access_mask: u32,
    dependency_flags: u32,
}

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

plain! { PushConstantRange, 12, 4;
    stage_flags: u32,
    offset: u32,
    size: u32,
}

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

plain! { VertexInputBindingDescription, 12, 4;
    binding: u32,
    stride: u32,
    input_rate: u32,
}

plain! { VertexInputAttributeDescription, 16, 4;
    location: u32,
    binding: u32,
    format: u32,
    offset: u32,
}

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

plain! { Viewport, 24, 4;
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    min_depth: f32,
    max_depth: f32,
}

plain! { Rect2D, 16, 4;
    offset: Offset2D,
    extent: Extent2D,
}

plain! { Offset2D, 8, 4;
    x: i32,
    y: i32,
}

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

plain! { StencilOpState, 28, 4;
    fail_op: u32,
    pass_op: u32,
    depth_fail_op: u32,
    compare_op: u32,
    compare_mask: u32,
    write_mask: u32,
    reference: u32,
}

info! { PipelineColorBlendStateCreateInfo, size = 56, align = 8, s_type = 26;
    flags: u32,
    logic_op_enable: u32,
    logic_op: u32,
    attachment_count: u32,
    p_attachments: *const PipelineColorBlendAttachmentState,
    blend_constants: [f32; 4],
}

#[cfg(feature = "blend-gpu")]
info! { PipelineColorBlendAdvancedStateCreateInfoEXT, size = 32, align = 8, s_type = 1000148002;
    src_premultiplied: u32,
    dst_premultiplied: u32,
    blend_overlap: u32,
}

plain! { PipelineColorBlendAttachmentState, 32, 4;
    blend_enable: u32,
    src_color_blend_factor: u32,
    dst_color_blend_factor: u32,
    color_blend_op: u32,
    src_alpha_blend_factor: u32,
    dst_alpha_blend_factor: u32,
    alpha_blend_op: u32,
    color_write_mask: u32,
}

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

plain! { MemoryRequirements, 24, 8;
    size: u64,
    alignment: u64,
    memory_type_bits: u32,
}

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

plain! { ComponentMapping, 16, 4;
    r: u32,
    g: u32,
    b: u32,
    a: u32,
}

plain! { ImageSubresourceRange, 20, 4;
    aspect_mask: u32,
    base_mip_level: u32,
    level_count: u32,
    base_array_layer: u32,
    layer_count: u32,
}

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

plain! { BufferImageCopy, 56, 8;
    buffer_offset: u64,
    buffer_row_length: u32,
    buffer_image_height: u32,
    image_subresource: ImageSubresourceLayers,
    image_offset: Offset3D,
    image_extent: Extent3D,
}

plain! { ImageSubresourceLayers, 16, 4;
    aspect_mask: u32,
    mip_level: u32,
    base_array_layer: u32,
    layer_count: u32,
}

plain! { Offset3D, 12, 4;
    x: i32,
    y: i32,
    z: i32,
}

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
plain! { PhysicalDeviceFormatProperties, 12, 4;
    core_features: u32,
    optimal_tiling_features: u32,
    buffer_features: u32,
}

#[cfg(feature = "textures")]
plain! { DescriptorSetLayoutBinding, 24, 8;
    binding: u32,
    descriptor_type: u32,
    descriptor_count: u32,
    stage_flags: u32,
    p_immutable_samplers: *const c_void,
}

#[cfg(feature = "textures")]
info! { DescriptorSetLayoutCreateInfo, size = 32, align = 8, s_type = 32;
    flags: u32,
    binding_count: u32,
    p_bindings: *const DescriptorSetLayoutBinding,
}

#[cfg(feature = "textures")]
plain! { DescriptorPoolSize, 8, 4;
    descriptor_type: u32,
    descriptor_count: u32,
}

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
plain! { DescriptorImageInfo, 24, 8;
    sampler: Sampler,
    image_view: ImageView,
    image_layout: u32,
}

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

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
info! { QueryPoolCreateInfo, size = 32, align = 8, s_type = 11;
    flags: u32,
    query_type: u32,
    query_count: u32,
    pipeline_statistics: u32,
}

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
info! { PhysicalDeviceMemoryProperties2, size = 536, align = 8, s_type = 1000059006;
    memory_properties: PhysicalDeviceMemoryProperties,
}

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
info! { PhysicalDeviceMemoryBudgetPropertiesEXT, size = 272, align = 8, s_type = 1000237000;
    heap_budget: [u64; 16],
    heap_usage: [u64; 16],
}

#[cfg(feature = "blend-gpu")]
info! { PhysicalDeviceProperties2, size = 840, align = 8, s_type = 1000059001;
    properties: PhysicalDeviceProperties,
}

#[cfg(feature = "blend-gpu")]
info! { PhysicalDeviceFeatures2, size = 240, align = 8, s_type = 1000059000;
    // VkPhysicalDeviceFeatures is 55 VkBool32 fields. Only the
    // chained extension feature below is read, so the core fields
    // stay unnamed padding the driver fills, split at the largest
    // array length with a Default impl.
    features: [u32; 32],
    features_tail: [u32; 23],
}

#[cfg(feature = "blend-gpu")]
info! { PhysicalDeviceBlendOperationAdvancedFeaturesEXT, size = 24, align = 8, s_type = 1000148000;
    advanced_blend_coherent_operations: u32,
}

#[cfg(feature = "blend-gpu")]
info! { PhysicalDeviceBlendOperationAdvancedPropertiesEXT, size = 40, align = 8, s_type = 1000148001;
    advanced_blend_max_color_attachments: u32,
    advanced_blend_independent_blend: u32,
    advanced_blend_non_premultiplied_src_color: u32,
    advanced_blend_non_premultiplied_dst_color: u32,
    advanced_blend_correlated_overlap: u32,
    advanced_blend_all_operations: u32,
}

linked! {
native_fns! {
        create_instance = "vkCreateInstance"(
            p_create_info: *const InstanceCreateInfo,
            p_allocator: *const c_void,
            p_instance: *mut Instance,
        ) -> i32,
        destroy_instance = "vkDestroyInstance"(instance: Instance, p_allocator: *const c_void),
    #[cfg(target_os = "linux")]
        create_wayland_surface = "vkCreateWaylandSurfaceKHR"(
            instance: Instance,
            p_create_info: *const WaylandSurfaceCreateInfo,
            p_allocator: *const c_void,
            p_surface: *mut Surface,
        ) -> i32,
    #[cfg(target_os = "windows")]
        create_win32_surface = "vkCreateWin32SurfaceKHR"(
            instance: Instance,
            p_create_info: *const Win32SurfaceCreateInfo,
            p_allocator: *const c_void,
            p_surface: *mut Surface,
        ) -> i32,
        destroy_surface = "vkDestroySurfaceKHR"(instance: Instance, surface: Surface, p_allocator: *const c_void),
}
}

vk_fns! {
        enumerate_physical_devices = "vkEnumeratePhysicalDevices"(
            instance: Instance,
            p_physical_device_count: *mut u32,
            p_physical_devices: *mut PhysicalDevice,
        ) -> i32,
        get_physical_device_properties = "vkGetPhysicalDeviceProperties"(
            physical_device: PhysicalDevice,
            p_properties: *mut PhysicalDeviceProperties,
        ),
        get_physical_device_memory_properties = "vkGetPhysicalDeviceMemoryProperties"(
            physical_device: PhysicalDevice,
            p_memory_properties: *mut PhysicalDeviceMemoryProperties,
        ),
        get_physical_device_queue_family_properties = "vkGetPhysicalDeviceQueueFamilyProperties"(
            physical_device: PhysicalDevice,
            p_queue_family_property_count: *mut u32,
            p_queue_family_properties: *mut QueueFamilyProperties,
        ),
        create_device = "vkCreateDevice"(
            physical_device: PhysicalDevice,
            p_create_info: *const DeviceCreateInfo,
            p_allocator: *const c_void,
            p_device: *mut Device,
        ) -> i32,
        destroy_device = "vkDestroyDevice"(device: Device, p_allocator: *const c_void),
        get_device_queue = "vkGetDeviceQueue"(
            device: Device,
            queue_family_index: u32,
            queue_index: u32,
            p_queue: *mut Queue,
        ),
        device_wait_idle = "vkDeviceWaitIdle"(device: Device) -> i32,
        get_physical_device_surface_support = "vkGetPhysicalDeviceSurfaceSupportKHR"(
            physical_device: PhysicalDevice,
            queue_family_index: u32,
            surface: Surface,
            p_supported: *mut u32,
        ) -> i32,
        get_physical_device_surface_formats = "vkGetPhysicalDeviceSurfaceFormatsKHR"(
            physical_device: PhysicalDevice,
            surface: Surface,
            p_surface_format_count: *mut u32,
            p_surface_formats: *mut SurfaceFormat,
        ) -> i32,
        get_physical_device_surface_capabilities = "vkGetPhysicalDeviceSurfaceCapabilitiesKHR"(
            physical_device: PhysicalDevice,
            surface: Surface,
            p_surface_capabilities: *mut SurfaceCapabilities,
        ) -> i32,
        get_physical_device_surface_present_modes = "vkGetPhysicalDeviceSurfacePresentModesKHR"(
            physical_device: PhysicalDevice,
            surface: Surface,
            p_present_mode_count: *mut u32,
            p_present_modes: *mut u32,
        ) -> i32,
        enumerate_device_extension_properties = "vkEnumerateDeviceExtensionProperties"(
            physical_device: PhysicalDevice,
            p_layer_name: *const c_char,
            p_property_count: *mut u32,
            p_properties: *mut ExtensionProperties,
        ) -> i32,
        create_swapchain = "vkCreateSwapchainKHR"(
            device: Device,
            p_create_info: *const SwapchainCreateInfo,
            p_allocator: *const c_void,
            p_swapchain: *mut Swapchain,
        ) -> i32,
        destroy_swapchain = "vkDestroySwapchainKHR"(device: Device, swapchain: Swapchain, p_allocator: *const c_void),
        get_swapchain_images = "vkGetSwapchainImagesKHR"(
            device: Device,
            swapchain: Swapchain,
            p_swapchain_image_count: *mut u32,
            p_swapchain_images: *mut Image,
        ) -> i32,
        acquire_next_image = "vkAcquireNextImageKHR"(
            device: Device,
            swapchain: Swapchain,
            timeout: u64,
            semaphore: Semaphore,
            fence: Fence,
            p_image_index: *mut u32,
        ) -> i32,
        queue_present = "vkQueuePresentKHR"(queue: Queue, p_present_info: *const PresentInfo) -> i32,
        create_render_pass = "vkCreateRenderPass"(
            device: Device,
            p_create_info: *const RenderPassCreateInfo,
            p_allocator: *const c_void,
            p_render_pass: *mut RenderPass,
        ) -> i32,
        destroy_render_pass = "vkDestroyRenderPass"(device: Device, render_pass: RenderPass, p_allocator: *const c_void),
        create_shader_module = "vkCreateShaderModule"(
            device: Device,
            p_create_info: *const ShaderModuleCreateInfo,
            p_allocator: *const c_void,
            p_shader_module: *mut ShaderModule,
        ) -> i32,
        destroy_shader_module = "vkDestroyShaderModule"(
            device: Device,
            shader_module: ShaderModule,
            p_allocator: *const c_void,
        ),
        create_pipeline_layout = "vkCreatePipelineLayout"(
            device: Device,
            p_create_info: *const PipelineLayoutCreateInfo,
            p_allocator: *const c_void,
            p_pipeline_layout: *mut PipelineLayout,
        ) -> i32,
        destroy_pipeline_layout = "vkDestroyPipelineLayout"(
            device: Device,
            pipeline_layout: PipelineLayout,
            p_allocator: *const c_void,
        ),
        create_graphics_pipelines = "vkCreateGraphicsPipelines"(
            device: Device,
            pipeline_cache: PipelineCache,
            create_info_count: u32,
            p_create_infos: *const GraphicsPipelineCreateInfo,
            p_allocator: *const c_void,
            p_pipelines: *mut Pipeline,
        ) -> i32,
        destroy_pipeline = "vkDestroyPipeline"(device: Device, pipeline: Pipeline, p_allocator: *const c_void),
        create_image = "vkCreateImage"(
            device: Device,
            p_create_info: *const ImageCreateInfo,
            p_allocator: *const c_void,
            p_image: *mut Image,
        ) -> i32,
        destroy_image = "vkDestroyImage"(device: Device, image: Image, p_allocator: *const c_void),
        get_image_memory_requirements = "vkGetImageMemoryRequirements"(
            device: Device,
            image: Image,
            p_memory_requirements: *mut MemoryRequirements,
        ),
        allocate_memory = "vkAllocateMemory"(
            device: Device,
            p_allocate_info: *const MemoryAllocateInfo,
            p_allocator: *const c_void,
            p_memory: *mut DeviceMemory,
        ) -> i32,
        free_memory = "vkFreeMemory"(device: Device, memory: DeviceMemory, p_allocator: *const c_void),
        bind_image_memory = "vkBindImageMemory"(
            device: Device,
            image: Image,
            memory: DeviceMemory,
            memory_offset: u64,
        ) -> i32,
        create_image_view = "vkCreateImageView"(
            device: Device,
            p_create_info: *const ImageViewCreateInfo,
            p_allocator: *const c_void,
            p_view: *mut ImageView,
        ) -> i32,
        destroy_image_view = "vkDestroyImageView"(device: Device, image_view: ImageView, p_allocator: *const c_void),
        create_framebuffer = "vkCreateFramebuffer"(
            device: Device,
            p_create_info: *const FramebufferCreateInfo,
            p_allocator: *const c_void,
            p_framebuffer: *mut Framebuffer,
        ) -> i32,
        destroy_framebuffer = "vkDestroyFramebuffer"(
            device: Device,
            framebuffer: Framebuffer,
            p_allocator: *const c_void,
        ),
        create_buffer = "vkCreateBuffer"(
            device: Device,
            p_create_info: *const BufferCreateInfo,
            p_allocator: *const c_void,
            p_buffer: *mut Buffer,
        ) -> i32,
        destroy_buffer = "vkDestroyBuffer"(device: Device, buffer: Buffer, p_allocator: *const c_void),
        get_buffer_memory_requirements = "vkGetBufferMemoryRequirements"(
            device: Device,
            buffer: Buffer,
            p_memory_requirements: *mut MemoryRequirements,
        ),
        bind_buffer_memory = "vkBindBufferMemory"(
            device: Device,
            buffer: Buffer,
            memory: DeviceMemory,
            memory_offset: u64,
        ) -> i32,
        map_memory = "vkMapMemory"(
            device: Device,
            memory: DeviceMemory,
            offset: u64,
            size: u64,
            flags: u32,
            pp_data: *mut *mut c_void,
        ) -> i32,
        unmap_memory = "vkUnmapMemory"(device: Device, memory: DeviceMemory),
        create_fence = "vkCreateFence"(
            device: Device,
            p_create_info: *const FenceCreateInfo,
            p_allocator: *const c_void,
            p_fence: *mut Fence,
        ) -> i32,
        destroy_fence = "vkDestroyFence"(device: Device, fence: Fence, p_allocator: *const c_void),
        get_fence_status = "vkGetFenceStatus"(device: Device, fence: Fence) -> i32,
        wait_for_fences = "vkWaitForFences"(
            device: Device,
            fence_count: u32,
            p_fences: *const Fence,
            wait_all: u32,
            timeout: u64,
        ) -> i32,
        reset_fences = "vkResetFences"(device: Device, fence_count: u32, p_fences: *const Fence) -> i32,
        create_semaphore = "vkCreateSemaphore"(
            device: Device,
            p_create_info: *const SemaphoreCreateInfo,
            p_allocator: *const c_void,
            p_semaphore: *mut Semaphore,
        ) -> i32,
        destroy_semaphore = "vkDestroySemaphore"(device: Device, semaphore: Semaphore, p_allocator: *const c_void),
        create_command_pool = "vkCreateCommandPool"(
            device: Device,
            p_create_info: *const CommandPoolCreateInfo,
            p_allocator: *const c_void,
            p_command_pool: *mut CommandPool,
        ) -> i32,
        destroy_command_pool = "vkDestroyCommandPool"(
            device: Device,
            command_pool: CommandPool,
            p_allocator: *const c_void,
        ),
        allocate_command_buffers = "vkAllocateCommandBuffers"(
            device: Device,
            p_allocate_info: *const CommandBufferAllocateInfo,
            p_command_buffers: *mut CommandBuffer,
        ) -> i32,
    #[cfg(feature = "textures")]
        reset_command_buffer = "vkResetCommandBuffer"(command_buffer: CommandBuffer, flags: u32) -> i32,
        begin_command_buffer = "vkBeginCommandBuffer"(
            command_buffer: CommandBuffer,
            p_begin_info: *const CommandBufferBeginInfo,
        ) -> i32,
        end_command_buffer = "vkEndCommandBuffer"(command_buffer: CommandBuffer) -> i32,
        cmd_begin_render_pass = "vkCmdBeginRenderPass"(
            command_buffer: CommandBuffer,
            p_render_pass_begin: *const RenderPassBeginInfo,
            contents: u32,
        ),
        cmd_end_render_pass = "vkCmdEndRenderPass"(command_buffer: CommandBuffer),
        cmd_bind_pipeline = "vkCmdBindPipeline"(
            command_buffer: CommandBuffer,
            pipeline_bind_point: u32,
            pipeline: Pipeline,
        ),
        cmd_set_viewport = "vkCmdSetViewport"(
            command_buffer: CommandBuffer,
            first_viewport: u32,
            viewport_count: u32,
            p_viewports: *const Viewport,
        ),
        cmd_set_scissor = "vkCmdSetScissor"(
            command_buffer: CommandBuffer,
            first_scissor: u32,
            scissor_count: u32,
            p_scissors: *const Rect2D,
        ),
        cmd_bind_vertex_buffers = "vkCmdBindVertexBuffers"(
            command_buffer: CommandBuffer,
            first_binding: u32,
            binding_count: u32,
            p_buffers: *const Buffer,
            p_offsets: *const u64,
        ),
        cmd_draw = "vkCmdDraw"(
            command_buffer: CommandBuffer,
            vertex_count: u32,
            instance_count: u32,
            first_vertex: u32,
            first_instance: u32,
        ),
    #[cfg(feature = "mesh3d")]
        cmd_bind_index_buffer = "vkCmdBindIndexBuffer"(
            command_buffer: CommandBuffer,
            buffer: Buffer,
            offset: u64,
            index_type: u32,
        ),
    #[cfg(feature = "mesh3d")]
        cmd_draw_indexed = "vkCmdDrawIndexed"(
            command_buffer: CommandBuffer,
            index_count: u32,
            instance_count: u32,
            first_index: u32,
            vertex_offset: i32,
            first_instance: u32,
        ),
        cmd_push_constants = "vkCmdPushConstants"(
            command_buffer: CommandBuffer,
            layout: PipelineLayout,
            stage_flags: u32,
            offset: u32,
            size: u32,
            p_values: *const c_void,
        ),
        queue_submit = "vkQueueSubmit"(
            queue: Queue,
            submit_count: u32,
            p_submits: *const SubmitInfo,
            fence: Fence,
        ) -> i32,
    #[cfg(all(test,feature="window",not(target_os="macos")))]
        cmd_copy_image_to_buffer = "vkCmdCopyImageToBuffer"(
            command_buffer: CommandBuffer,
            src_image: Image,
            src_image_layout: u32,
            dst_buffer: Buffer,
            region_count: u32,
            p_regions: *const BufferImageCopy,
        ),
    #[cfg(any(all(test,feature="window",not(target_os="macos")), feature = "textures"))]
        cmd_pipeline_barrier = "vkCmdPipelineBarrier"(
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
        ),
    #[cfg(feature = "textures")]
        create_descriptor_set_layout = "vkCreateDescriptorSetLayout"(
            device: Device,
            p_create_info: *const DescriptorSetLayoutCreateInfo,
            p_allocator: *const c_void,
            p_set_layout: *mut DescriptorSetLayout,
        ) -> i32,
    #[cfg(feature = "textures")]
        destroy_descriptor_set_layout = "vkDestroyDescriptorSetLayout"(
            device: Device,
            layout: DescriptorSetLayout,
            p_allocator: *const c_void,
        ),
    #[cfg(feature = "textures")]
        create_descriptor_pool = "vkCreateDescriptorPool"(
            device: Device,
            p_create_info: *const DescriptorPoolCreateInfo,
            p_allocator: *const c_void,
            p_descriptor_pool: *mut DescriptorPool,
        ) -> i32,
    #[cfg(feature = "textures")]
        destroy_descriptor_pool = "vkDestroyDescriptorPool"(
            device: Device,
            descriptor_pool: DescriptorPool,
            p_allocator: *const c_void,
        ),
    #[cfg(feature = "textures")]
        allocate_descriptor_sets = "vkAllocateDescriptorSets"(
            device: Device,
            p_allocate_info: *const DescriptorSetAllocateInfo,
            p_descriptor_sets: *mut DescriptorSet,
        ) -> i32,
    #[cfg(feature = "textures")]
        update_descriptor_sets = "vkUpdateDescriptorSets"(
            device: Device,
            write_descriptor_set_count: u32,
            p_descriptor_writes: *const WriteDescriptorSet,
            descriptor_copy_count: u32,
            p_descriptor_copies: *const c_void,
        ),
    #[cfg(feature = "textures")]
        create_sampler = "vkCreateSampler"(
            device: Device,
            p_create_info: *const SamplerCreateInfo,
            p_allocator: *const c_void,
            p_sampler: *mut Sampler,
        ) -> i32,
    #[cfg(feature = "textures")]
        destroy_sampler = "vkDestroySampler"(device: Device, sampler: Sampler, p_allocator: *const c_void),
    #[cfg(feature = "textures")]
        cmd_bind_descriptor_sets = "vkCmdBindDescriptorSets"(
            command_buffer: CommandBuffer,
            pipeline_bind_point: u32,
            layout: PipelineLayout,
            first_set: u32,
            descriptor_set_count: u32,
            p_descriptor_sets: *const DescriptorSet,
            dynamic_offset_count: u32,
            p_dynamic_offsets: *const u32,
        ),
    #[cfg(feature = "textures")]
        cmd_copy_buffer_to_image = "vkCmdCopyBufferToImage"(
            command_buffer: CommandBuffer,
            src_buffer: Buffer,
            dst_image: Image,
            dst_image_layout: u32,
            region_count: u32,
            p_regions: *const BufferImageCopy,
        ),
    #[cfg(feature = "textures")]
        get_physical_device_format_properties = "vkGetPhysicalDeviceFormatProperties"(
            physical_device: PhysicalDevice,
            format: u32,
            p_format_properties: *mut PhysicalDeviceFormatProperties,
        ),
    #[cfg(all(test,feature="window",not(target_os="macos")))]
        create_query_pool = "vkCreateQueryPool"(
            device: Device,
            p_create_info: *const QueryPoolCreateInfo,
            p_allocator: *const c_void,
            p_query_pool: *mut QueryPool,
        ) -> i32,
    #[cfg(all(test,feature="window",not(target_os="macos")))]
        destroy_query_pool = "vkDestroyQueryPool"(device: Device, query_pool: QueryPool, p_allocator: *const c_void),
    #[cfg(all(test,feature="window",not(target_os="macos")))]
        get_query_pool_results = "vkGetQueryPoolResults"(
            device: Device,
            query_pool: QueryPool,
            first_query: u32,
            query_count: u32,
            data_size: usize,
            p_data: *mut c_void,
            stride: u64,
            flags: u32,
        ) -> i32,
    #[cfg(all(test,feature="window",not(target_os="macos")))]
        cmd_reset_query_pool = "vkCmdResetQueryPool"(
            command_buffer: CommandBuffer,
            query_pool: QueryPool,
            first_query: u32,
            query_count: u32,
        ),
    #[cfg(all(test,feature="window",not(target_os="macos")))]
        cmd_write_timestamp = "vkCmdWriteTimestamp"(
            command_buffer: CommandBuffer,
            pipeline_stage: u32,
            query_pool: QueryPool,
            query: u32,
        ),
    #[cfg(all(not(target_os="macos"),any(all(test,feature="window"),feature="blend-gpu")))]
        enumerate_instance_extension_properties = "vkEnumerateInstanceExtensionProperties"(
            p_layer_name: *const c_char,
            p_property_count: *mut u32,
            p_properties: *mut ExtensionProperties,
        ) -> i32,
    #[cfg(any(all(test,feature="window",not(target_os="macos")), feature = "blend-gpu"))]
        get_instance_proc_addr = "vkGetInstanceProcAddr"(
            instance: Instance,
            p_name: *const c_char,
        ) -> Option<unsafe extern "C" fn()>,
}

#[cfg(all(test, feature = "window", not(target_os = "macos")))]
pub type GetMemoryProperties2Khr =
    unsafe extern "C" fn(PhysicalDevice, *mut PhysicalDeviceMemoryProperties2);

#[cfg(feature = "blend-gpu")]
pub type GetPhysicalDeviceProperties2Khr =
    unsafe extern "C" fn(PhysicalDevice, *mut PhysicalDeviceProperties2);

#[cfg(feature = "blend-gpu")]
pub type GetPhysicalDeviceFeatures2Khr =
    unsafe extern "C" fn(PhysicalDevice, *mut PhysicalDeviceFeatures2);
