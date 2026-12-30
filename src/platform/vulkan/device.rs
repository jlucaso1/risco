use super::ffi as vk;
use crate::Error;

use std::{
    alloc::{Layout, alloc, dealloc},
    ffi::CStr,
    ptr::{null, null_mut},
};

#[cfg(all(target_os = "linux", feature = "window"))]
use std::sync::Mutex;
// One shared instance for overlapping Linux Wayland sessions with the
// same extension configuration. Destroying a sibling instance that
// created a Wayland surface crashes the next vkAcquireNextImageKHR on
// the surviving device on NVIDIA driver 620.85.02, so overlapping
// sessions share an instance and the last owner destroys it after its
// own device and surface are gone. Creation and last-owner destruction
// both run under this lock, so they cannot race each other.
#[cfg(all(target_os = "linux", feature = "window"))]
struct SharedInstance {
    instance: vk::Instance,
    properties2: bool,
    owners: usize,
}
// SAFETY: SharedInstance values are only created, read, and destroyed
// while holding the SHARED_INSTANCE lock, so the instance handle never
// crosses threads outside that synchronization.
#[cfg(all(target_os = "linux", feature = "window"))]
unsafe impl Send for SharedInstance {}
#[cfg(all(target_os = "linux", feature = "window"))]
static SHARED_INSTANCE: Mutex<Option<SharedInstance>> = Mutex::new(None);

pub(super) type Result<T> = std::result::Result<T, Error>;

/// Destroy `handle` on `device` when it is not the null handle.
///
/// # Safety
/// For a non-null handle, it must be live, belong to `device`, and be
/// valid for `destroy` with a null allocator. The caller must also meet
/// that function's completion and host-synchronization requirements, as
/// it would for calling `destroy` directly.
#[allow(dead_code)]
pub(super) unsafe fn destroy_if_present<T: vk::VkHandle>(
    device: vk::Device,
    handle: T,
    destroy: unsafe extern "C" fn(vk::Device, T, *const std::ffi::c_void),
) {
    if handle.is_present() {
        unsafe { destroy(device, handle, null()) };
    }
}

pub(super) fn check(code: i32) -> Result<()> {
    if code == vk::SUCCESS {
        Ok(())
    } else {
        Err(match code {
            vk::ERROR_OUT_OF_HOST_MEMORY | vk::ERROR_OUT_OF_DEVICE_MEMORY => Error::OutOfMemory,
            vk::ERROR_DEVICE_LOST => Error::DeviceLost,
            vk::ERROR_SURFACE_LOST => Error::SurfaceLost,
            code => Error::Vulkan(code),
        })
    }
}

pub(super) fn create<T: Default>(call: impl FnOnce(*mut T) -> i32) -> Result<T> {
    let mut out = T::default();
    check(call(&mut out))?;
    Ok(out)
}

// Vulkan guarantees a null terminator inside each 256-byte name
// array. The empty fallback covers a driver that breaks that rule
// without reading past the array.
fn vulkan_cstr(bytes: &[u8]) -> &CStr {
    CStr::from_bytes_until_nul(bytes).unwrap_or(c"")
}

/// Whether the advanced blend properties Risco needs hold.
/// Coherent operations make overlapping fragments blend in
/// primitive order like basic blending and the CPU rasterizer;
/// without it a memory dependency would have to separate every
/// overlapping fragment, which one draw cannot express. The
/// fragment color is straight, so non-premultiplied source
/// support is required, while the premultiplied destination and
/// uncorrelated overlap the pipelines use are the defaults no
/// property gates. The separable modes stay available when
/// `advancedBlendAllOperations` is false; that property only
/// gates the Porter-Duff advanced operations Risco never emits.
#[cfg(feature = "blend-gpu")]
fn advanced_blend_usable(
    coherent: u32,
    non_premultiplied_src: u32,
    max_color_attachments: u32,
) -> bool {
    coherent != 0 && non_premultiplied_src != 0 && max_color_attachments >= 1
}

/// Query the extension feature and properties through
/// `VK_KHR_get_physical_device_properties2`, which the caller has
/// enabled on the instance. Any missing entry point reads as
/// unsupported instead of failing device creation.
#[cfg(feature = "blend-gpu")]
fn advanced_blend_supported(instance: vk::Instance, physical: vk::PhysicalDevice) -> bool {
    // SAFETY: The names and signatures match vulkan_core.h. Each
    // pointer is used only when the loader returns one for this
    // instance, and the chained structs outlive both calls.
    unsafe {
        let Some(get_properties) =
            vk::get_instance_proc_addr(instance, c"vkGetPhysicalDeviceProperties2KHR".as_ptr())
        else {
            return false;
        };
        let Some(get_features) =
            vk::get_instance_proc_addr(instance, c"vkGetPhysicalDeviceFeatures2KHR".as_ptr())
        else {
            return false;
        };
        let get_properties: vk::GetPhysicalDeviceProperties2Khr =
            std::mem::transmute(get_properties);
        let get_features: vk::GetPhysicalDeviceFeatures2Khr = std::mem::transmute(get_features);
        let mut blend_properties = vk::PhysicalDeviceBlendOperationAdvancedPropertiesEXT::default();
        let mut properties = vk::PhysicalDeviceProperties2 {
            p_next: std::ptr::addr_of_mut!(blend_properties).cast(),
            ..Default::default()
        };
        get_properties(physical, &mut properties);
        let mut blend_features = vk::PhysicalDeviceBlendOperationAdvancedFeaturesEXT::default();
        let mut features = vk::PhysicalDeviceFeatures2 {
            p_next: std::ptr::addr_of_mut!(blend_features).cast(),
            ..Default::default()
        };
        get_features(physical, &mut features);
        advanced_blend_usable(
            blend_features.advanced_blend_coherent_operations,
            blend_properties.advanced_blend_non_premultiplied_src_color,
            blend_properties.advanced_blend_max_color_attachments,
        )
    }
}

/// Non-generic retry loop behind [`enumerate`]. Returns the raw
/// allocation, the count the call reported, and the capacity in
/// elements. Allocation failure is out of memory, as a failed
/// reservation was before. The `init` callback default-fills the
/// fresh allocation before the fill call, because a fill call may
/// leave parts of each element unwritten, a name tail past its
/// NUL terminator or padding the driver never touches. Without
/// it the returned Vec would claim initialized elements over
/// uninitialized bytes.
fn enumerate_raw(
    elem_size: usize,
    elem_align: usize,
    init: &mut dyn FnMut(*mut u8, usize),
    call: &mut dyn FnMut(*mut u32, *mut u8) -> i32,
) -> Result<(*mut u8, usize, usize)> {
    for _ in 0..4 {
        let mut n = 0;
        check(call(&mut n, null_mut()))?;
        if n == 0 {
            return Ok((null_mut(), 0, 0));
        }
        let count = n as usize;
        let Some(bytes) = count.checked_mul(elem_size) else {
            return Err(Error::OutOfMemory);
        };
        let Ok(layout) = Layout::from_size_align(bytes, elem_align) else {
            return Err(Error::OutOfMemory);
        };
        // SAFETY: `layout` is the exact allocation handed to the
        // caller and freed on every error or retry path below.
        let ptr = unsafe { alloc(layout) };
        if ptr.is_null() {
            return Err(Error::OutOfMemory);
        }
        init(ptr, count);
        let result = call(&mut n, ptr);
        if result == vk::INCOMPLETE {
            // SAFETY: `ptr` came from `alloc(layout)` above and is
            // freed once here.
            unsafe { dealloc(ptr, layout) };
            continue;
        }
        if let Err(error) = check(result) {
            // SAFETY: as above.
            unsafe { dealloc(ptr, layout) };
            return Err(error);
        }
        if n as usize > count {
            // SAFETY: as above.
            unsafe { dealloc(ptr, layout) };
            return Err(Error::InvalidDeviceData);
        }
        return Ok((ptr, n as usize, count));
    }
    Err(Error::InvalidDeviceData)
}

pub(super) fn enumerate<T: Default + Copy>(
    mut call: impl FnMut(*mut u32, *mut T) -> i32,
) -> Result<Vec<T>> {
    let (ptr, count, cap) = enumerate_raw(
        core::mem::size_of::<T>(),
        core::mem::align_of::<T>(),
        &mut |ptr, count| {
            // SAFETY: `enumerate_raw` allocated `count` elements
            // with the layout of `T` and hands the pointer over
            // before any fill call, so writing one default per
            // element stays inside the allocation.
            unsafe {
                for i in 0..count {
                    (ptr.cast::<T>()).add(i).write(T::default());
                }
            }
        },
        &mut |n, p| call(n, p.cast::<T>()),
    )?;
    if cap == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: `enumerate_raw` allocated `cap` elements with the
    // layout of `[T; cap]`, the init callback default-filled
    // every element before the fill call, and the call then
    // reported `count` of them. Parts a fill leaves unwritten
    // hold the defaults, so every claimed element is fully
    // initialized. Every other path freed the allocation. The
    // layout matches what dropping this Vec computes, element
    // size being a multiple of the alignment.
    Ok(unsafe { Vec::from_raw_parts(ptr.cast::<T>(), count, cap) })
}

/// Who owns the instance and device handles. A shared instance is
/// released by the last owner under the shared lock. Borrowed handles
/// belong to the host, so drop destroys nothing.
#[derive(Clone, Copy, Default, PartialEq)]
enum Ownership {
    #[default]
    Owned,
    #[cfg(feature = "vulkan-host")]
    Host,
    #[cfg(all(target_os = "linux", feature = "window"))]
    Shared,
    #[cfg(all(feature = "embed", not(target_os = "macos")))]
    Borrowed,
}

#[derive(Default)]
pub(super) struct Context {
    pub instance: vk::Instance,
    pub physical: vk::PhysicalDevice,
    pub surface: vk::Surface,
    pub device: vk::Device,
    pub family: u32,
    pub queue: vk::Queue,
    pub memory: vk::PhysicalDeviceMemoryProperties,
    pub(super) properties: vk::PhysicalDeviceProperties,
    /// Whether this device was created with
    /// `VK_KHR_incremental_present` enabled. Only the owned
    /// connect path sets it, when the physical device offers
    /// the extension. A borrowed device keeps the default:
    /// its enablement cannot be queried, so damage never
    /// chains there.
    #[cfg(feature = "vulkan-damage")]
    pub incremental_present: bool,
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    pub timestamp_valid_bits: u32,
    #[cfg(all(test, feature = "window", not(target_os = "macos")))]
    pub memory_budget_enabled: bool,
    #[cfg(any(
        all(test, feature = "window", not(target_os = "macos")),
        feature = "blend-gpu"
    ))]
    pub properties2_enabled: bool,
    // The device was created with VK_EXT_blend_operation_advanced
    // and its coherent-operations feature enabled, so advanced
    // blend pipelines may be built on it. Borrowed devices never
    // set this: enablement cannot be queried from host handles.
    #[cfg(feature = "blend-gpu")]
    pub advanced_blend: bool,
    #[cfg_attr(
        all(
            feature = "vulkan-host",
            any(not(feature = "window"), target_os = "macos")
        ),
        allow(dead_code)
    )]
    ownership: Ownership,
}

impl Context {
    #[cfg(feature = "vulkan-host")]
    #[allow(dead_code)] // The standalone device probe never borrows a host surface.
    pub fn host(instance: vk::Instance, surface: vk::Surface) -> Self {
        Self {
            instance,
            surface,
            ownership: Ownership::Host,
            ..Self::default()
        }
    }

    linked! {
    pub fn new<const N: usize>(extensions: [&CStr; N]) -> Result<Self> {
        let ptrs = extensions.map(CStr::as_ptr);
        let app = vk::ApplicationInfo {
            p_engine_name: c"Risco".as_ptr(),
            api_version: 1 << 22,
            ..Default::default()
        };
        #[cfg(any(all(test,feature="window"), feature = "blend-gpu"))]
        let mut names: Vec<*const std::ffi::c_char> = ptrs.to_vec();
        #[cfg(any(all(test,feature="window"), feature = "blend-gpu"))]
        let mut properties2_enabled = false;
        #[cfg(any(all(test,feature="window"), feature = "blend-gpu"))]
        if let Ok(props) =
            enumerate(|n, p| unsafe { vk::enumerate_instance_extension_properties(null(), n, p) })
            && props.iter().any(|ext| {
                vulkan_cstr(&ext.extension_name) == c"VK_KHR_get_physical_device_properties2"
            })
        {
            properties2_enabled = true;
            names.push(c"VK_KHR_get_physical_device_properties2".as_ptr());
        }
        #[cfg(any(all(test,feature="window"), feature = "blend-gpu"))]
        let (extension_count, extension_names) = (names.len() as u32, names.as_ptr());
        #[cfg(not(any(all(test,feature="window"), feature = "blend-gpu")))]
        let (extension_count, extension_names) = (ptrs.len() as u32, ptrs.as_ptr());
        let info = vk::InstanceCreateInfo {
            p_application_info: &app,
            enabled_extension_count: extension_count,
            pp_enabled_extension_names: extension_names,
            ..Default::default()
        };
        let make_instance = || create(|out| unsafe { vk::create_instance(&info, null(), out) });
        #[cfg(all(target_os = "linux",feature="window"))]
        {
            #[cfg(any(all(test,feature="window"), feature = "blend-gpu"))]
            let key_properties2 = properties2_enabled;
            #[cfg(not(any(all(test,feature="window"), feature = "blend-gpu")))]
            let key_properties2 = false;
            // Eligible only for the exact surface configuration the
            // window path requests. Anything else keeps its own
            // instance, including the standalone probe on Linux.
            let has = |name: &CStr| extensions.contains(&name);
            let eligible = has(c"VK_KHR_surface")
                && has(c"VK_KHR_wayland_surface")
                && extensions.iter().all(|ext| {
                    *ext == c"VK_KHR_surface"
                        || *ext == c"VK_KHR_wayland_surface"
                        || *ext == c"VK_KHR_get_physical_device_properties2"
                })
                && extension_count == 2 + key_properties2 as u32;
            let mut shared_instance = None;
            if eligible {
                let mut shared = SHARED_INSTANCE
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                match &mut *shared {
                    Some(owner) if owner.properties2 == key_properties2 => {
                        owner.owners += 1;
                        shared_instance = Some(owner.instance);
                    }
                    Some(_) => {}
                    None => {
                        let instance = make_instance()?;
                        *shared = Some(SharedInstance {
                            instance,
                            properties2: key_properties2,
                            owners: 1,
                        });
                        shared_instance = Some(instance);
                    }
                }
            }
            if let Some(instance) = shared_instance {
                return Ok(Self {
                    instance,
                    ownership: Ownership::Shared,
                    #[cfg(any(all(test,feature="window"), feature = "blend-gpu"))]
                    properties2_enabled,
                    ..Self::default()
                });
            }
        }
        let instance = make_instance()?;
        Ok(Self {
            instance,
            #[cfg(any(all(test,feature="window"), feature = "blend-gpu"))]
            properties2_enabled,
            ..Self::default()
        })
    }

    }

    pub fn devices(&self) -> Result<Vec<vk::PhysicalDevice>> {
        enumerate(|n, p| unsafe { vk::enumerate_physical_devices(self.instance, n, p) })
    }

    pub fn connect(&mut self, physical: vk::PhysicalDevice) -> Result<bool> {
        let present = !self.surface.0.is_null();
        let swapchain = c"VK_KHR_swapchain";
        unsafe {
            #[cfg(all(test, feature = "window", not(target_os = "macos")))]
            let mut budget_enabled = false;
            #[cfg(not(all(test, feature = "window", not(target_os = "macos"))))]
            let budget_enabled = false;
            #[cfg(feature = "blend-gpu")]
            let mut blend_enabled = false;
            #[cfg(feature = "vulkan-damage")]
            let mut incremental_enabled = false;
            #[cfg(feature = "vulkan-host")]
            let mut portability = false;
            if present {
                let extensions = enumerate(|n, p| {
                    vk::enumerate_device_extension_properties(physical, null(), n, p)
                })?;
                if !extensions
                    .iter()
                    .any(|ext| vulkan_cstr(&ext.extension_name) == swapchain)
                {
                    return Ok(false);
                }
                #[cfg(feature = "vulkan-host")]
                {
                    portability = extensions.iter().any(|ext| {
                        vulkan_cstr(&ext.extension_name) == c"VK_KHR_portability_subset"
                    });
                }
                #[cfg(feature = "vulkan-damage")]
                {
                    incremental_enabled = extensions.iter().any(|ext| {
                        vulkan_cstr(&ext.extension_name) == c"VK_KHR_incremental_present"
                    });
                }
                #[cfg(all(test, feature = "window", not(target_os = "macos")))]
                if self.properties2_enabled
                    && extensions
                        .iter()
                        .any(|ext| vulkan_cstr(&ext.extension_name) == c"VK_EXT_memory_budget")
                {
                    budget_enabled = true;
                }
                #[cfg(feature = "blend-gpu")]
                if self.properties2_enabled
                    && extensions.iter().any(|ext| {
                        vulkan_cstr(&ext.extension_name) == c"VK_EXT_blend_operation_advanced"
                    })
                    && advanced_blend_supported(self.instance, physical)
                {
                    blend_enabled = true;
                }
            }
            let families = enumerate(|n, p| {
                vk::get_physical_device_queue_family_properties(physical, n, p);
                vk::SUCCESS
            })?;
            for (i, q) in families.iter().enumerate() {
                if q.queue_flags & vk::QUEUE_GRAPHICS_BIT == 0 || q.queue_count == 0 {
                    continue;
                }
                let family = i as u32;
                if present {
                    let supported = create(|out| {
                        vk::get_physical_device_surface_support(physical, family, self.surface, out)
                    })?;
                    if supported == 0 {
                        continue;
                    }
                }
                let queue = vk::DeviceQueueCreateInfo {
                    queue_family_index: family,
                    queue_count: 1,
                    p_queue_priorities: &1.,
                    ..Default::default()
                };
                // The count alone decides how many entries the driver
                // reads, so the disabled budget entry stays unread.
                #[cfg(not(any(
                    feature = "vulkan-host",
                    feature = "blend-gpu",
                    feature = "vulkan-damage"
                )))]
                let (names, extension_count) = (
                    [swapchain.as_ptr(), c"VK_EXT_memory_budget".as_ptr()],
                    present as u32 + budget_enabled as u32,
                );
                // With an optional extension, entries pack in
                // enablement order, because any subset can be on.
                #[cfg(any(
                    feature = "vulkan-host",
                    feature = "blend-gpu",
                    feature = "vulkan-damage"
                ))]
                let (names, extension_count) = {
                    let mut names = [swapchain.as_ptr();
                        2 + cfg!(feature = "vulkan-host") as usize
                            + cfg!(feature = "blend-gpu") as usize
                            + cfg!(feature = "vulkan-damage") as usize];
                    let mut count = 0;
                    if present {
                        names[count] = swapchain.as_ptr();
                        count += 1;
                    }
                    #[cfg(feature = "vulkan-damage")]
                    if incremental_enabled {
                        names[count] = c"VK_KHR_incremental_present".as_ptr();
                        count += 1;
                    }
                    #[cfg(feature = "vulkan-host")]
                    if portability {
                        names[count] = c"VK_KHR_portability_subset".as_ptr();
                        count += 1;
                    }
                    if budget_enabled {
                        names[count] = c"VK_EXT_memory_budget".as_ptr();
                        count += 1;
                    }
                    #[cfg(feature = "blend-gpu")]
                    if blend_enabled {
                        names[count] = c"VK_EXT_blend_operation_advanced".as_ptr();
                        count += 1;
                    }
                    (names, count as u32)
                };
                let info = vk::DeviceCreateInfo {
                    queue_create_info_count: 1,
                    p_queue_create_infos: &queue,
                    enabled_extension_count: extension_count,
                    pp_enabled_extension_names: names.as_ptr(),
                    ..Default::default()
                };
                #[cfg(feature = "blend-gpu")]
                let blend_features = vk::PhysicalDeviceBlendOperationAdvancedFeaturesEXT {
                    advanced_blend_coherent_operations: 1,
                    ..Default::default()
                };
                #[cfg(feature = "blend-gpu")]
                let info = {
                    let mut info = info;
                    if blend_enabled {
                        info.p_next = std::ptr::addr_of!(blend_features).cast();
                    }
                    info
                };
                self.device = create(|out| vk::create_device(physical, &info, null(), out))?;
                #[cfg(feature = "blend-gpu")]
                {
                    self.advanced_blend = blend_enabled;
                }
                #[cfg(all(test, feature = "window", not(target_os = "macos")))]
                {
                    self.timestamp_valid_bits = q.timestamp_valid_bits;
                    self.memory_budget_enabled = budget_enabled;
                }
                self.physical = physical;
                self.family = family;
                #[cfg(feature = "vulkan-damage")]
                {
                    self.incremental_present = incremental_enabled;
                }
                vk::get_device_queue(self.device, family, 0, &mut self.queue);
                vk::get_physical_device_properties(physical, &mut self.properties);
                vk::get_physical_device_memory_properties(physical, &mut self.memory);
                return Ok(true);
            }
        }
        Ok(false)
    }

    // The probe example includes this file without the texture store.
    #[allow(dead_code)]
    pub fn max_image_dimension_2d(&self) -> u32 {
        self.properties.limits.max_image_dimension_2d
    }

    pub fn name(&self) -> &CStr {
        vulkan_cstr(&self.properties.device_name)
    }
}

#[cfg(all(feature = "embed", not(target_os = "macos")))]
impl Context {
    /// A context over instance, device and surface handles the host
    /// owns. Validation reads extension and present support and
    /// queries properties. Drop destroys none of the borrowed
    /// handles.
    // The probe example includes this file without a borrower.
    #[allow(dead_code)]
    pub(super) fn borrowed(
        instance: vk::Instance,
        physical: vk::PhysicalDevice,
        device: vk::Device,
        surface: vk::Surface,
        family: u32,
        queue: vk::Queue,
    ) -> Result<Self> {
        unsafe {
            let extensions = enumerate(|n, p| {
                vk::enumerate_device_extension_properties(physical, null(), n, p)
            })?;
            if !extensions
                .iter()
                .any(|ext| vulkan_cstr(&ext.extension_name) == c"VK_KHR_swapchain")
            {
                return Err(crate::Error::NoDevice);
            }
            let supported = create(|out| {
                vk::get_physical_device_surface_support(physical, family, surface, out)
            })?;
            if supported == 0 {
                return Err(crate::Error::NoDevice);
            }
            let families = enumerate(|n, p| {
                vk::get_physical_device_queue_family_properties(physical, n, p);
                vk::SUCCESS
            })?;
            let Some(family_props) = families.get(family as usize) else {
                return Err(crate::Error::NoDevice);
            };
            if family_props.queue_flags & vk::QUEUE_GRAPHICS_BIT == 0
                || family_props.queue_count == 0
            {
                return Err(crate::Error::NoDevice);
            }
            let queue = if vk::VkHandle::is_present(queue) {
                queue
            } else {
                let mut found = vk::Queue::default();
                vk::get_device_queue(device, family, 0, &mut found);
                found
            };
            if !vk::VkHandle::is_present(queue) {
                return Err(crate::Error::NoDevice);
            }
            let mut ctx = Self {
                instance,
                physical,
                surface,
                device,
                family,
                queue,
                ownership: Ownership::Borrowed,
                ..Self::default()
            };
            vk::get_physical_device_properties(physical, &mut ctx.properties);
            vk::get_physical_device_memory_properties(physical, &mut ctx.memory);
            Ok(ctx)
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        #[cfg(all(feature = "embed", not(target_os = "macos")))]
        if self.ownership == Ownership::Borrowed {
            return;
        }
        unsafe {
            if !self.device.0.is_null() {
                vk::destroy_device(self.device, null());
            }
            linked! {
            #[cfg(feature="vulkan-host")]
            if self.ownership == Ownership::Host {return;}
            if !self.surface.0.is_null() {
                vk::destroy_surface(self.instance, self.surface, null());
            }
            match self.ownership {
                #[cfg(feature="vulkan-host")]
                Ownership::Host=>{},
                #[cfg(all(feature = "embed", not(target_os = "macos")))]
                Ownership::Borrowed => {}
                #[cfg(all(target_os = "linux",feature="window"))]
                Ownership::Shared => {
                    if !self.instance.0.is_null() {
                        // Destroy under the lock so a concurrent creation
                        // cannot slip between the last owner dropping and
                        // the shared instance being destroyed.
                        let mut shared = SHARED_INSTANCE
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        if let Some(owner) = shared.as_mut() {
                            debug_assert_eq!(owner.instance.0, self.instance.0);
                            owner.owners -= 1;
                            if owner.owners == 0
                                && let Some(owner) = shared.take()
                            {
                                vk::destroy_instance(owner.instance, null());
                            }
                        }
                    }
                }
                Ownership::Owned => {
                    if !self.instance.0.is_null() {
                        vk::destroy_instance(self.instance, null());
                    }
                }
            }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    #[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
    struct Pair {
        bytes: [u8; 16],
    }

    #[test]
    fn enumerate_defaults_unwritten_bytes() {
        // The fill writes only a prefix and its NUL into each
        // element. Everything past that must read back as the
        // default, not whatever the allocation happened to hold.
        let written = enumerate::<Pair>(|n, p| {
            if p.is_null() {
                unsafe { *n = 2 };
                return vk::SUCCESS;
            }
            unsafe {
                *n = 2;
                for i in 0..2 {
                    let elem = p.add(i);
                    (*elem).bytes[0] = 65;
                    (*elem).bytes[1] = 66;
                    (*elem).bytes[2] = 0;
                }
            }
            vk::SUCCESS
        })
        .unwrap();
        let mut want = [0u8; 16];
        want[0] = 65;
        want[1] = 66;
        assert_eq!(written, [Pair { bytes: want }, Pair { bytes: want }]);
        // A fill that writes nothing at all leaves pure defaults.
        let untouched = enumerate::<Pair>(|n, p| {
            if p.is_null() {
                unsafe { *n = 1 };
            }
            vk::SUCCESS
        })
        .unwrap();
        assert_eq!(untouched, [Pair::default()]);
    }

    #[test]
    fn enumerate_retries_after_incomplete_with_fresh_defaults() {
        // The first fill scribbles over the allocation and reports
        // INCOMPLETE. The retry must start from fresh defaults,
        // not from the scribbled bytes of the abandoned attempt.
        let attempts = std::cell::Cell::new(0usize);
        let written = enumerate::<Pair>(|n, p| {
            if p.is_null() {
                unsafe { *n = 1 };
                return vk::SUCCESS;
            }
            let attempt = attempts.get();
            attempts.set(attempt + 1);
            unsafe {
                *n = 1;
                if attempt == 0 {
                    (*p).bytes = [0xff; 16];
                    return vk::INCOMPLETE;
                }
                (*p).bytes[0] = 67;
            }
            vk::SUCCESS
        })
        .unwrap();
        let mut want = [0u8; 16];
        want[0] = 67;
        assert_eq!(written, [Pair { bytes: want }]);
        assert_eq!(attempts.get(), 2);
    }

    #[cfg(feature = "blend-gpu")]
    #[test]
    fn advanced_blend_needs_coherence_straight_source_and_one_attachment() {
        assert!(advanced_blend_usable(1, 1, 1));
        assert!(advanced_blend_usable(1, 1, 8));
        assert!(!advanced_blend_usable(0, 1, 1));
        assert!(!advanced_blend_usable(1, 0, 1));
        assert!(!advanced_blend_usable(1, 1, 0));
    }

    #[test]
    fn vulkan_results_map_to_typed_errors() {
        assert_eq!(check(vk::SUCCESS), Ok(()));
        assert_eq!(check(vk::ERROR_DEVICE_LOST), Err(Error::DeviceLost));
        assert_eq!(check(vk::ERROR_SURFACE_LOST), Err(Error::SurfaceLost));
        assert_eq!(
            check(vk::ERROR_OUT_OF_DEVICE_MEMORY),
            Err(Error::OutOfMemory)
        );
        assert_eq!(
            check(vk::ERROR_OUT_OF_DATE),
            Err(Error::Vulkan(vk::ERROR_OUT_OF_DATE))
        );
    }
}
