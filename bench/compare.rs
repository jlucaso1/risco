mod memory;
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const COUNT: usize = 131072;
const BYTES: usize = COUNT * size_of::<risco::Vertex>();
const ROUNDS: u32 = 1024;
const SAMPLES: usize = 5;

fn input(path: &Path) -> io::Result<()> {
    let mut file = io::BufWriter::new(File::create(path)?);
    file.write_all(&ROUNDS.to_le_bytes())?;
    for f in [0.6f32, 0.8] {
        file.write_all(&f.to_le_bytes())?;
    }
    for i in 0..COUNT as u32 {
        for f in [
            i as f32 / 512. - 128.,
            (i % 97) as f32,
            2. - i as f32 / 311.,
        ] {
            file.write_all(&f.to_le_bytes())?;
        }
        file.write_all(&i.wrapping_mul(2654435761).to_le_bytes())?;
    }
    file.flush()
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("{cmd:?} exited with {status}").into());
    }
    Ok(())
}

fn cpu_list(list: &str) -> Vec<u32> {
    list.trim()
        .split(',')
        .flat_map(|entry| {
            let (lo, hi) = entry.split_once('-').unwrap_or((entry, entry));
            lo.parse::<u32>().unwrap()..=hi.parse::<u32>().unwrap()
        })
        .collect()
}

fn core() -> Result<(u32, String)> {
    let status = fs::read_to_string("/proc/self/status")?;
    let cpus = cpu_list(
        status
            .lines()
            .find_map(|l| l.strip_prefix("Cpus_allowed_list:"))
            .ok_or("no CPU affinity")?,
    );
    for pmu in ["cpu_core", "cpu_atom"] {
        if let Ok(text) = fs::read_to_string(format!("/sys/bus/event_source/devices/{pmu}/cpus")) {
            let members = cpu_list(&text);
            if let Some(&cpu) = cpus.iter().find(|n| members.contains(n)) {
                return Ok((
                    cpu,
                    format!("task-clock,{pmu}/instructions/u,{pmu}/cycles/u"),
                ));
            }
        }
    }
    Ok((
        *cpus.first().ok_or("empty CPU affinity")?,
        "task-clock,instructions:u,cycles:u".into(),
    ))
}

struct Program {
    path: PathBuf,
    output: PathBuf,
    samples: Vec<f64>,
    counts: Vec<[f64; 3]>,
}

impl Program {
    fn new(path: PathBuf, dir: &Path, name: &str) -> Self {
        Self {
            path,
            output: dir.join(name),
            samples: vec![],
            counts: vec![],
        }
    }

    fn memory(&self, source: &Path, cpu: u32) -> Result<[u64; 3]> {
        let mut child = Command::new("taskset")
            .args(["-c", &cpu.to_string()])
            .arg(&self.path)
            .stdin(File::open(source)?)
            .stdout(Stdio::piped())
            .spawn()?;
        let mut pipe = child.stdout.take().unwrap();
        let mut first = [0; 1];
        // The 2 MiB output exceeds a fresh Linux pipe here, keeping the buffer live during sampling.
        let snapshot = pipe
            .read_exact(&mut first)
            .and_then(|_| fs::read_to_string(format!("/proc/{}/smaps_rollup", child.id())));
        let copied = io::copy(&mut pipe, &mut io::sink())?;
        if !child.wait()?.success() || copied + 1 != BYTES as u64 {
            return Err("invalid memory run".into());
        }
        Ok(memory::kib(&snapshot?)?)
    }
}

fn compare_files(left: &Path, right: &Path) -> Result<()> {
    compare_output(File::open(left)?, File::open(right)?, right)
}

fn compare_output(mut a: impl Read, mut b: impl Read, right: &Path) -> Result<()> {
    const BLOCK: usize = 32 * 1024;
    const _: () = assert!(BYTES.is_multiple_of(BLOCK));
    let (mut x, mut y) = ([0; BLOCK], [0; BLOCK]);
    for start in (0..BYTES).step_by(BLOCK) {
        a.read_exact(&mut x)?;
        b.read_exact(&mut y)?;
        if x != y {
            let offset = x.iter().zip(&y).position(|(l, r)| l != r).unwrap();
            return Err(format!(
                "output mismatch at byte {} in {}",
                start + offset,
                right.display()
            )
            .into());
        }
    }
    if a.read(&mut [0])? != 0 || b.read(&mut [0])? != 0 {
        return Err("excess vertex data".into());
    }
    Ok(())
}

fn median(mut xs: Vec<f64>) -> f64 {
    xs.sort_unstable_by(f64::total_cmp);
    xs[xs.len() / 2]
}

fn main() -> Result<()> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Err("comparison requires Linux x86_64".into());
    }
    env::set_current_dir(env!("CARGO_MANIFEST_DIR"))?;
    run(
        Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into())).args([
            "build",
            "--locked",
            "--release",
            "--no-default-features",
            "--example",
            "rotate",
        ]),
    )?;
    let dir = PathBuf::from("target").join(format!("comparison-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let source = dir.join("vertices.bin");
    input(&source)?;
    let ir = dir.join("rotate-ir");
    let mut clang = Command::new("clang");
    clang.args(["-O3", "-march=x86-64"]);
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx") {
        clang.arg("-mavx");
    }
    run(clang.args(["-s", "bench/rotate.ll", "-o"]).arg(&ir))?;
    let mut programs = [
        Program::new("target/release/examples/rotate".into(), &dir, "rust.bin"),
        Program::new(ir, &dir, "llvm.bin"),
    ];
    let (cpu, events) = core()?;
    let mut counters = true;
    let mut timings = File::create(dir.join("wall.csv"))?;
    writeln!(timings, "round,program,ms")?;

    for sample in 0..=SAMPLES {
        for index in [sample % 2, 1 - sample % 2] {
            let p = &mut programs[index];
            let mut cmd = Command::new("taskset");
            cmd.args(["-c", &cpu.to_string()])
                .arg(&p.path)
                .stdin(File::open(&source)?)
                .stdout(File::create(&p.output)?);
            let start = Instant::now();
            run(&mut cmd)?;
            let ms = start.elapsed().as_secs_f64() * 1000.;
            if sample == 0 {
                continue;
            }
            writeln!(timings, "{sample},{},{ms}", p.path.display())?;
            p.samples.push(ms);
            if counters {
                let stats = dir.join(format!("perf-{index}-{sample}.txt"));
                let result = Command::new("taskset")
                    .env("LC_ALL", "C")
                    .args([
                        "-c",
                        &cpu.to_string(),
                        "perf",
                        "stat",
                        "--no-big-num",
                        "-x",
                        ";",
                        "-e",
                        &events,
                        "-o",
                    ])
                    .arg(&stats)
                    .arg("--")
                    .arg(&p.path)
                    .stdin(File::open(&source)?)
                    .stdout(File::create(p.output.with_extension("perf"))?)
                    .status()?;
                let data = if result.success() {
                    fs::read_to_string(&stats)?
                } else {
                    String::new()
                };
                let values: Vec<f64> = data
                    .lines()
                    .filter_map(|line| {
                        let mut fields = line.split(';');
                        let value = fields.next()?.parse().ok()?;
                        (fields.nth(3)? == "100.00").then_some(value)
                    })
                    .collect();
                if let Ok(row) = values.try_into() {
                    compare_files(&p.output, &p.output.with_extension("perf"))?;
                    p.counts.push(row);
                } else {
                    counters = false;
                    eprintln!("perf counters unavailable or multiplexed");
                }
            }
        }
        compare_files(&programs[0].output, &programs[1].output)?;
    }
    println!(
        "{COUNT} vertices x {ROUNDS} passes, {} bytes identical, CPU {cpu}, median of {SAMPLES}",
        BYTES
    );
    println!(
        "program   bytes     wall_ms  CPU_ms      instructions       cycles     RSS     PSS     USS (KiB)"
    );
    for (label, p) in ["Rust", "LLVM IR"].into_iter().zip(programs) {
        let [rss, pss, uss] = p.memory(&source, cpu)?;
        let totals = if counters {
            let m = |i: usize| median(p.counts.iter().map(|x| x[i]).collect());
            format!("{:7.2} {:17.0} {:12.0}", m(0), m(1), m(2))
        } else {
            format!("{:>38}", "n/a")
        };
        println!(
            "{label:8} {:7} {:10.2} {totals} {rss:7} {pss:7} {uss:7}",
            p.path.metadata()?.len(),
            median(p.samples)
        );
    }
    println!("Files in {}", dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_the_entire_output_including_length() {
        let zeros = |n: usize| io::repeat(0).take(n as u64);
        let path = Path::new("sample");
        compare_output(zeros(BYTES), zeros(BYTES), path).unwrap();
        for n in [0, BYTES - 1, BYTES + 1] {
            assert!(compare_output(zeros(BYTES), zeros(n), path).is_err());
        }
        for index in [0, 32767, 32768, BYTES - 1] {
            let changed = zeros(index)
                .chain(&[1u8][..])
                .chain(zeros(BYTES - index - 1));
            let error = compare_output(zeros(BYTES), changed, path).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("output mismatch at byte {index} in sample")
            );
        }
    }
}
