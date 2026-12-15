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
        if !child.wait()?.success() || copied + 1 != (COUNT * 16) as u64 {
            return Err("invalid memory run".into());
        }
        let text = snapshot?;
        let kb = |key: &str| -> Result<u64> {
            Ok(text
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .and_then(|line| line.split_whitespace().next())
                .ok_or("missing smaps field")?
                .parse()?)
        };
        Ok([
            kb("Rss:")?,
            kb("Pss:")?,
            kb("Private_Clean:")? + kb("Private_Dirty:")?,
        ])
    }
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
    run(Command::new("forge").args([
        "build",
        "--locked",
        "--release",
        "--no-default-features",
        "--example",
        "rotate",
    ]))?;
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
                    if fs::read(p.output.with_extension("perf"))? != fs::read(&p.output)? {
                        return Err("perf output mismatch".into());
                    }
                    p.counts.push(row);
                } else {
                    counters = false;
                    eprintln!("perf counters unavailable or multiplexed");
                }
            }
        }
        let a = fs::read(&programs[0].output)?;
        let b = fs::read(&programs[1].output)?;
        if a.len() != COUNT * 16 || a != b {
            return Err(format!(
                "output mismatch at byte {:?} in {}",
                a.iter().zip(&b).position(|(a, b)| a != b),
                dir.display()
            )
            .into());
        }
    }
    println!(
        "{COUNT} vertices x {ROUNDS} passes, {} bytes identical, CPU {cpu}, median of {SAMPLES}",
        COUNT * 16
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
