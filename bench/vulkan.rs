mod memory;
use std::{ffi::c_void, ptr::null_mut};

type Handle = *mut c_void;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[repr(C)]
#[derive(Default)]
struct InstanceInfo {
    kind: u32,
    next: Handle,
    flags: u32,
    app: Handle,
    layers: u32,
    layer_names: Handle,
    extensions: u32,
    extension_names: Handle,
}

#[repr(C)]
#[derive(Default)]
struct QueueInfo {
    kind: u32,
    next: Handle,
    flags: u32,
    family: u32,
    count: u32,
    priorities: *const f32,
}

#[repr(C)]
#[derive(Default)]
struct DeviceInfo {
    kind: u32,
    next: Handle,
    flags: u32,
    count: u32,
    queues: *const QueueInfo,
    layers: u32,
    layer_names: Handle,
    extensions: u32,
    extension_names: Handle,
    features: Handle,
}

#[repr(C)]
#[derive(Clone, Default)]
struct QueueFamily {
    flags: u32,
    count: u32,
    timestamp_bits: u32,
    granularity: [u32; 3],
}

#[link(name = "vulkan")]
unsafe extern "C" {
    fn vkCreateInstance(info: *const InstanceInfo, allocator: Handle, out: *mut Handle) -> i32;
    fn vkEnumeratePhysicalDevices(instance: Handle, count: *mut u32, list: *mut Handle) -> i32;
    fn vkGetPhysicalDeviceQueueFamilyProperties(
        device: Handle,
        count: *mut u32,
        list: *mut QueueFamily,
    );
    fn vkCreateDevice(
        physical: Handle,
        info: *const DeviceInfo,
        allocator: Handle,
        out: *mut Handle,
    ) -> i32;
    fn vkDestroyDevice(device: Handle, allocator: Handle);
    fn vkDestroyInstance(instance: Handle, allocator: Handle);
}

struct Probe {
    instance: Handle,
    device: Handle,
}

impl Drop for Probe {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                vkDestroyDevice(self.device, null_mut());
            }
            vkDestroyInstance(self.instance, null_mut());
        }
    }
}

fn check(code: i32) -> Result<()> {
    if code != 0 {
        return Err(format!("VkResult {code}").into());
    }
    Ok(())
}

fn memory(tag: &str) -> Result<()> {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup")?;
    let [rss, pss, uss] = memory::kib(&text)?;
    println!("{tag} KiB RSS {rss} PSS {pss} USS {uss}");
    Ok(())
}

fn main() -> Result<()> {
    memory("start")?;
    // SAFETY: Info structs and queue priorities stay live through each synchronous
    // call. Probe takes ownership only after each successful creation.
    unsafe {
        let mut instance = null_mut();
        let info = InstanceInfo {
            kind: 1,
            ..Default::default()
        };
        check(vkCreateInstance(&info, null_mut(), &mut instance))?;
        let mut probe = Probe {
            instance,
            device: null_mut(),
        };
        let mut n = 0;
        check(vkEnumeratePhysicalDevices(instance, &mut n, null_mut()))?;
        if n == 0 {
            return Err("no Vulkan device".into());
        }
        let mut devices = vec![null_mut(); n as usize];
        check(vkEnumeratePhysicalDevices(
            instance,
            &mut n,
            devices.as_mut_ptr(),
        ))?;
        if n == 0 {
            return Err("Vulkan device disappeared".into());
        }
        println!("Using device 0 of {n}");
        memory("enumeration")?;
        let physical = devices[0];
        vkGetPhysicalDeviceQueueFamilyProperties(physical, &mut n, null_mut());
        let mut families = vec![QueueFamily::default(); n as usize];
        vkGetPhysicalDeviceQueueFamilyProperties(physical, &mut n, families.as_mut_ptr());
        let family = families
            .iter()
            .position(|q| q.flags & 1 != 0 && q.count > 0)
            .ok_or("no graphics queue")? as u32;
        let queue = QueueInfo {
            kind: 2,
            family,
            count: 1,
            priorities: &1.,
            ..Default::default()
        };
        let info = DeviceInfo {
            kind: 3,
            count: 1,
            queues: &queue,
            ..Default::default()
        };
        let mut device = null_mut();
        check(vkCreateDevice(physical, &info, null_mut(), &mut device))?;
        probe.device = device;
        memory("device")
    }
}
