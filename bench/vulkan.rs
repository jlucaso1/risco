use risco::Error;
#[path = "../src/linux/vulkan/device.rs"]
mod device;
#[allow(dead_code)]
#[path = "../src/linux/vulkan/ffi.rs"]
mod ffi;
mod memory;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn memory(tag: &str) -> Result<()> {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup")?;
    let [rss, pss, uss] = memory::kib(&text)?;
    println!("{tag} KiB RSS {rss} PSS {pss} USS {uss}");
    Ok(())
}

fn main() -> Result<()> {
    memory("start")?;
    let mut context = device::Context::new([])?;
    let devices = context.devices()?;
    let physical = *devices.first().ok_or("no Vulkan device")?;
    println!("Using device 0 of {}", devices.len());
    memory("enumeration")?;
    if !context.connect(physical)? {
        return Err("no graphics queue".into());
    }
    eprintln!("Vulkan {:?}", context.name());
    memory("device")
}
