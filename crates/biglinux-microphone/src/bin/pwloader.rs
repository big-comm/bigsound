//! `biglinux-microphone-pwloader` — minimal PipeWire client that loads a
//! module into its own local context and stays alive until SIGTERM/SIGINT.
//!
//! # Why this exists
//!
//! A filter chain loaded into the PipeWire daemon itself would take the whole
//! audio server down with it when a plugin crashes. Hosted here, each module
//! runs in a client process of its own: a crash ends that loader, which systemd
//! restarts, and each chain starts and stops independently. Like
//! `pipewire -c filter-chain.conf`, the loader is a client of the main daemon,
//! which schedules the exported nodes with the rest of the graph. When the
//! loader receives SIGTERM it drops its Core proxy, the module is unloaded and
//! its nodes leave the graph; the audio server keeps running.
//!
//! # Usage
//!
//! ```text
//! biglinux-microphone-pwloader [--node <props-file>] <module-name> <args-file> [...]
//! ```
//!
//! Each `args-file` is read verbatim and passed as that module's `args`
//! string. Multiple module/args pairs load all of them inside the same
//! Context, so they share one data-loop thread (no cross-process IPC,
//! no SMT contention between sibling NN inferences). Failure to open
//! any file or load any module exits non-zero and is visible to
//! systemd's `Restart=on-failure`.
//!
//! `--node` creates an `adapter` node in the daemon from a JSON object of
//! string properties, owned by this client: it leaves the graph when the loader
//! does. SIGHUP reloads every module from its args file again while such nodes
//! stay, which is how the output chain changes shape behind its sink.

use std::ffi::CString;
use std::mem;
use std::process::ExitCode;

use std::fs::read_to_string;

use pipewire as pw;
use pw::loop_::Signal;
use pw::proxy::ProxyT as _;

/// Optional frequency-based preference, restricted to the existing affinity
/// mask. Frequency is only a heuristic, not proof of a P/E-core topology.
fn prefer_fast_allowed_cpus() {
    let Ok(online_cpus) = read_to_string(std::path::Path::new("/sys/devices/system/cpu/online"))
    else {
        return;
    };

    // SAFETY: cpu_set_t is an initialized bitset of the size passed to libc.
    let mut allowed: libc::cpu_set_t = unsafe { mem::zeroed() };
    if unsafe { libc::sched_getaffinity(0, mem::size_of::<libc::cpu_set_t>(), &raw mut allowed) }
        != 0
    {
        return;
    }
    let mut cpus: Vec<(usize, u64)> = Vec::new();
    for cpu in parse_online_cpus(&online_cpus) {
        if cpu >= libc::CPU_SETSIZE as usize || !unsafe { libc::CPU_ISSET(cpu, &allowed) } {
            continue;
        }
        let path = std::path::Path::new("/sys/devices/system/cpu")
            .join(format!("cpu{cpu}"))
            .join("cpufreq/cpuinfo_max_freq");
        let Ok(raw) = read_to_string(&path) else {
            continue;
        };
        let Ok(freq) = raw.trim().parse::<u64>() else {
            continue;
        };
        cpus.push((cpu, freq));
    }

    if cpus.is_empty() {
        return;
    }

    let max_freq = cpus.iter().map(|(_, f)| *f).max().unwrap_or(0);
    let p_cores: Vec<usize> = cpus
        .iter()
        .filter(|(_, f)| *f == max_freq)
        .map(|(n, _)| *n)
        .collect();

    if p_cores.len() == cpus.len() {
        // Homogeneous CPU — nothing to gain from pinning.
        return;
    }

    // SAFETY: `cpu_set_t` is a plain bitset; zero-init via mem::zeroed
    // is the documented way to start an empty set before `CPU_SET`.
    // Every CPU index was checked against `CPU_SETSIZE`, and
    // `sched_setaffinity` reads `set` for exactly `size` bytes.
    unsafe {
        let mut set: libc::cpu_set_t = mem::zeroed();
        for cpu in &p_cores {
            libc::CPU_SET(*cpu, &mut set);
        }
        let rc = libc::sched_setaffinity(0, mem::size_of::<libc::cpu_set_t>(), &raw const set);
        if rc == 0 {
            eprintln!(
                "biglinux-microphone-pwloader: opted in to allowed high-frequency CPUs {p_cores:?} ({max_freq} kHz)"
            );
        } else {
            let error = std::io::Error::last_os_error();
            eprintln!("biglinux-microphone-pwloader: sched_setaffinity failed ({error})");
        }
    }
}

fn parse_online_cpus(raw: &str) -> Vec<usize> {
    raw.trim()
        .split(',')
        .flat_map(|part| {
            if let Some((start, end)) = part.split_once('-') {
                let start = start.parse::<usize>().ok();
                let end = end.parse::<usize>().ok();
                match (start, end) {
                    (Some(start), Some(end)) if start <= end => (start..=end).collect::<Vec<_>>(),
                    _ => Vec::new(),
                }
            } else {
                part.parse::<usize>()
                    .map_or_else(|_| Vec::new(), |cpu| vec![cpu])
            }
        })
        .collect()
}

/// Opt-in reservation of mappings already loaded. Never use MCL_FUTURE:
/// later runtime allocations must not fail merely because a lock budget is
/// exhausted. PipeWire retains ownership of its own real-time buffers.
fn lock_pages_in_ram() {
    // SAFETY: `mlockall` is a libc function with no preconditions on
    // process state. The flag bits are documented constants.
    let rc = unsafe { libc::mlockall(libc::MCL_CURRENT) };
    if rc == 0 {
        eprintln!("biglinux-microphone-pwloader: mlockall() OK — pages pinned");
        return;
    }
    let error = std::io::Error::last_os_error();
    eprintln!(
        "biglinux-microphone-pwloader: mlockall() failed ({error}) — \
         memory reservation was not enabled; automatic paging remains in use"
    );
}

#[path = "../config/runtime.rs"]
mod runtime_preferences;

fn loader_preferences() -> runtime_preferences::RuntimeConfig {
    let Some(root) = dirs::config_dir() else {
        return runtime_preferences::RuntimeConfig::default();
    };
    let Some(value) = std::fs::read(root.join("biglinux-microphone/settings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return runtime_preferences::RuntimeConfig::default();
    };
    serde_json::from_value(value["runtime"].clone()).unwrap_or_default()
}

/// One module and the file its args are read from, again on every reload.
struct Module {
    name: CString,
    args: std::path::PathBuf,
    /// Owned by the context; replaced on reload, destroyed with the context.
    handle: *mut pw::sys::pw_impl_module,
}

impl Module {
    fn read_args(&self) -> Result<CString, String> {
        let args =
            read_to_string(&self.args).map_err(|e| format!("read {}: {e}", self.args.display()))?;
        CString::new(args).map_err(|e| format!("module args: {e}"))
    }

    fn load(&mut self, context: &pw::context::ContextRc, args: &CString) -> Result<(), String> {
        // SAFETY: `pw::init()` has run and `context` is a live Context. The
        // returned module is owned by the context, which destroys it on drop
        // unless `reload` destroyed it first.
        self.handle = unsafe {
            pw::sys::pw_context_load_module(
                context.as_raw_ptr(),
                self.name.as_ptr(),
                args.as_ptr(),
                std::ptr::null_mut(),
            )
        };
        if self.handle.is_null() {
            return Err(format!(
                "pw_context_load_module failed for {}",
                self.name.to_string_lossy()
            ));
        }
        Ok(())
    }

    /// Replace the module with one built from its args file as it is now.
    /// Unreadable args leave the running module in place.
    fn reload(&mut self, context: &pw::context::ContextRc) -> Result<(), String> {
        let args = self.read_args()?;
        // SAFETY: `handle` came from a successful `pw_context_load_module` on
        // this context and has not been destroyed: `load` replaces it below.
        unsafe { pw::sys::pw_impl_module_destroy(self.handle) };
        self.load(context, &args)
    }
}

fn node_properties(path: &std::path::Path) -> Result<pw::properties::PropertiesBox, String> {
    let text = read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut properties = pw::properties::PropertiesBox::new();
    for (key, value) in object {
        let serde_json::Value::String(value) = value else {
            return Err(format!("{}: {key} is not a string", path.display()));
        };
        properties.insert(key, value);
    }
    Ok(properties)
}

/// What the command line asks for: nodes to create and modules to load, with
/// every file read up front so a bad path exits before PipeWire is touched.
type Request = (
    Vec<pw::properties::PropertiesBox>,
    Vec<Module>,
    Vec<CString>,
);

fn parse_arguments() -> Result<Request, String> {
    const USAGE: &str = "usage: biglinux-microphone-pwloader [--node <props-file>] <module> <args-file> [<module> <args-file> ...]";

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.is_empty() || !raw_args.len().is_multiple_of(2) {
        return Err(USAGE.to_owned());
    }
    let mut nodes = Vec::new();
    let mut modules = Vec::with_capacity(raw_args.len() / 2);
    let mut module_args = Vec::with_capacity(raw_args.len() / 2);
    for pair in raw_args.as_chunks::<2>().0 {
        let path = resolve_args_path(&pair[1])?;
        if pair[0] == "--node" {
            nodes.push(node_properties(&path)?);
            continue;
        }
        let module = Module {
            name: CString::new(pair[0].clone()).map_err(|e| format!("module name: {e}"))?,
            args: path,
            handle: std::ptr::null_mut(),
        };
        module_args.push(module.read_args()?);
        modules.push(module);
    }
    Ok((nodes, modules, module_args))
}

/// The main loop reads these signals from a signalfd, which sees only signals
/// blocked in every thread; the threads PipeWire starts inherit this mask.
/// Unblocked, SIGHUP would end the process on whichever thread the kernel
/// picked.
fn block_loop_signals() {
    // SAFETY: `set` is initialized by `sigemptyset` before use, and the caller
    // runs before any other thread exists.
    unsafe {
        let mut set: libc::sigset_t = mem::zeroed();
        libc::sigemptyset(&raw mut set);
        for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
            libc::sigaddset(&raw mut set, signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut());
    }
}

fn run() -> Result<(), String> {
    let (nodes, mut modules, module_args) = parse_arguments()?;

    let preferences = loader_preferences();
    if preferences.prefer_fast_cpus {
        prefer_fast_allowed_cpus();
    }

    block_loop_signals();
    pw::init();

    let main_loop =
        pw::main_loop::MainLoopRc::new(None).map_err(|e| format!("MainLoop::new: {e}"))?;
    // Denormal floats in decaying filter and network state cost tens of cycles
    // each on x86; flushing them to zero on the data threads costs nothing
    // audible.
    let context = pw::context::ContextRc::new(
        &main_loop,
        Some(pw::properties::properties! { "cpu.zero.denormals" => "true" }),
    )
    .map_err(|e| format!("Context::new: {e}"))?;
    // Hold the Core proxy: dropping it disconnects from the daemon, which
    // tears down every node every loaded module exported.
    let core = context
        .connect_rc(None)
        .map_err(|e| format!("connect: {e}"))?;

    // The daemon answers a failed creation on the new proxy's id, after this
    // call returned.
    let failed = std::rc::Rc::new(std::cell::Cell::new(false));
    let mut node_ids = Vec::with_capacity(nodes.len());
    let mut node_proxies = Vec::with_capacity(nodes.len());
    for properties in &nodes {
        let node: pw::node::Node = core
            .create_object("adapter", properties)
            .map_err(|e| format!("create node: {e}"))?;
        node_ids.push(node.upcast_ref().id());
        node_proxies.push(node);
    }
    let weak = main_loop.downgrade();
    let failure = failed.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _seq, _res, message| {
            if node_ids.contains(&id) {
                eprintln!("biglinux-microphone-pwloader: node not created: {message}");
                failure.set(true);
                if let Some(main_loop) = weak.upgrade() {
                    main_loop.quit();
                }
            }
        })
        .register();

    for (module, args) in modules.iter_mut().zip(&module_args) {
        module.load(&context, args)?;
    }

    if preferences.reserve_memory {
        lock_pages_in_ram();
    }

    let _quit_signals: Vec<_> = [Signal::INT, Signal::TERM]
        .into_iter()
        .map(|signal| {
            let weak = main_loop.downgrade();
            main_loop.loop_().add_signal_local(signal, move || {
                if let Some(m) = weak.upgrade() {
                    m.quit();
                }
            })
        })
        .collect();
    let modules = std::rc::Rc::new(std::cell::RefCell::new(modules));
    let weak = main_loop.downgrade();
    let reload_context = context.clone();
    let reload_modules = modules.clone();
    let failure = failed.clone();
    let _sig_hup = main_loop.loop_().add_signal_local(Signal::HUP, move || {
        for module in reload_modules.borrow_mut().iter_mut() {
            if let Err(error) = module.reload(&reload_context) {
                eprintln!("biglinux-microphone-pwloader: reload: {error}");
                // A destroyed module that did not load again leaves nothing
                // behind the node; exiting removes the node too.
                if module.handle.is_null() {
                    failure.set(true);
                    if let Some(main_loop) = weak.upgrade() {
                        main_loop.quit();
                    }
                }
            }
        }
    });

    main_loop.run();
    drop(node_proxies);
    if failed.get() {
        return Err("stopped after a failure".to_owned());
    }
    Ok(())
}

fn resolve_args_path(argument: &str) -> Result<std::path::PathBuf, String> {
    if let Some(name) = argument.strip_prefix("@config/") {
        if !matches!(
            name,
            "mic.args" | "aec.args" | "output.args" | "output-sink.args"
        ) {
            return Err("unknown application configuration name".into());
        }
        let root = dirs::config_dir().ok_or("XDG configuration directory is unavailable")?;
        Ok(root.join("biglinux-microphone").join(name))
    } else {
        Ok(std::path::PathBuf::from(argument))
    }
}

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() == Some("--check-config") {
        return match arguments.next().map(|name| resolve_args_path(&name)) {
            Some(Ok(path)) if path.is_file() => ExitCode::SUCCESS,
            _ => ExitCode::FAILURE,
        };
    }

    if let Err(e) = run() {
        eprintln!("biglinux-microphone-pwloader: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::parse_online_cpus;

    #[test]
    fn parses_sysfs_online_cpu_ranges() {
        assert_eq!(
            parse_online_cpus("0-3,8,10-11\n"),
            vec![0, 1, 2, 3, 8, 10, 11]
        );
    }

    #[test]
    fn ignores_malformed_online_cpu_ranges() {
        assert_eq!(parse_online_cpus("0-1,bad,5-3,7\n"), vec![0, 1, 7]);
    }
}
