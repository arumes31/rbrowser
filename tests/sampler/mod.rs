//! In-process sampling profiler for the engine thread (Windows x64), for tests only: ETW
//! profilers need an elevated shell. Every 2 ms the newest thread of the given name is suspended, its
//! stack unwound with the OS unwind tables (V8 registers its own), and resumed. `write` symbolizes
//! the stacks with dbghelp and writes folded stacks ("a;b;c count"), root first.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};

type Handle = isize;

#[repr(C)]
struct ThreadEntry32 {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_process_id: u32,
    base_pri: i32,
    delta_pri: i32,
    flags: u32,
}

#[repr(C, align(16))]
struct Context([u8; 1232]);

#[repr(C)]
struct SymbolInfoW {
    size_of_struct: u32,
    type_index: u32,
    reserved: [u64; 2],
    index: u32,
    size: u32,
    mod_base: u64,
    flags: u32,
    value: u64,
    address: u64,
    register: u32,
    scope: u32,
    tag: u32,
    name_len: u32,
    max_name_len: u32,
    name: [u16; 512],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Thread32First(snap: Handle, entry: *mut ThreadEntry32) -> i32;
    fn Thread32Next(snap: Handle, entry: *mut ThreadEntry32) -> i32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> Handle;
    fn GetThreadDescription(thread: Handle, desc: *mut *mut u16) -> i32;
    fn LocalFree(mem: *mut u16) -> *mut u16;
    fn CloseHandle(h: Handle) -> i32;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentProcess() -> Handle;
    fn SuspendThread(thread: Handle) -> u32;
    fn ResumeThread(thread: Handle) -> u32;
    fn GetThreadTimes(thread: Handle, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn GetThreadContext(thread: Handle, ctx: *mut Context) -> i32;
    fn RtlLookupFunctionEntry(pc: u64, image_base: *mut u64, history: *mut u8) -> *const u8;
    fn RtlVirtualUnwind(kind: u32, image_base: u64, pc: u64, entry: *const u8, ctx: *mut Context,
        handler_data: *mut *mut u8, establisher: *mut u64, pointers: *mut u8) -> *mut u8;
}

#[link(name = "dbghelp")]
unsafe extern "system" {
    fn SymInitializeW(process: Handle, path: *const u16, invade: i32) -> i32;
    fn SymFromAddrW(process: Handle, addr: u64, displacement: *mut u64, symbol: *mut SymbolInfoW) -> i32;
    fn SymSetOptions(options: u32) -> u32;
    fn SymAddrIncludeInlineTrace(process: Handle, addr: u64) -> u32;
    fn SymQueryInlineTrace(process: Handle, start: u64, start_ctx: u32, start_ret: u64, cur: u64, ctx: *mut u32, index: *mut u32) -> i32;
    fn SymFromInlineContextW(process: Handle, addr: u64, ctx: u32, displacement: *mut u64, symbol: *mut SymbolInfoW) -> i32;
    fn SymGetLineFromInlineContextW(process: Handle, addr: u64, ctx: u32, module_base: u64, displacement: *mut u32, line: *mut LineW64) -> i32;
    fn SymGetLineFromAddrW64(process: Handle, addr: u64, displacement: *mut u32, line: *mut LineW64) -> i32;
}

#[repr(C)]
struct LineW64 {
    size: u32,
    key: *mut u8,
    line: u32,
    file: *const u16,
    address: u64,
}

const RIP: usize = 0xF8;
const RSP: usize = 0x98;

fn get(ctx: &Context, at: usize) -> u64 {
    u64::from_le_bytes(ctx.0[at..at + 8].try_into().unwrap())
}

fn set(ctx: &mut Context, at: usize, v: u64) {
    ctx.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// The most recently created thread of this name: every tab has its own, all named alike.
fn find_thread(name: &str) -> Option<Handle> {
    // SAFETY: plain Win32 calls on this process's own threads.
    unsafe {
        let snap = CreateToolhelp32Snapshot(0x4, 0);
        let mut e = ThreadEntry32 { size: std::mem::size_of::<ThreadEntry32>() as u32, usage: 0, thread_id: 0, owner_process_id: 0, base_pri: 0, delta_pri: 0, flags: 0 };
        let mut ok = Thread32First(snap, &mut e) != 0;
        let mut found: Option<(u64, Handle)> = None;
        while ok {
            if e.owner_process_id == GetCurrentProcessId() {
                let h = OpenThread(0x0002 | 0x0008 | 0x0040 | 0x0400, 0, e.thread_id);
                if h != 0 {
                    let mut keep = false;
                    let mut desc: *mut u16 = std::ptr::null_mut();
                    if GetThreadDescription(h, &mut desc) >= 0 && !desc.is_null() {
                        let len = (0..).take_while(|&i| *desc.add(i) != 0).count();
                        if String::from_utf16_lossy(std::slice::from_raw_parts(desc, len)) == name {
                            let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
                            keep = GetThreadTimes(h, &mut created, &mut exited, &mut kernel, &mut user) != 0 && found.is_none_or(|(t, _)| created > t);
                            if keep && let Some((_, older)) = found.replace((created, h)) {
                                CloseHandle(older);
                            }
                        }
                        LocalFree(desc);
                    }
                    if !keep {
                        CloseHandle(h);
                    }
                }
            }
            ok = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found.map(|(_, h)| h)
    }
}

pub struct Sampler {
    stop: Arc<AtomicBool>,
    /// The thread to sample from now on, taken over by the sampling thread; 0 for no change.
    next: Arc<AtomicIsize>,
    stacks: Arc<Mutex<HashMap<Vec<u64>, u32>>>,
}

pub fn start(thread_name: &str) -> Option<Sampler> {
    let thread = (0..20).find_map(|_| find_thread(thread_name).or_else(|| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        None
    }));
    eprintln!("sampler: thread {thread_name} found: {}", thread.is_some());
    let mut thread = thread?;
    let stop = Arc::new(AtomicBool::new(false));
    let stacks = Arc::new(Mutex::new(HashMap::<Vec<u64>, u32>::new()));
    let next = Arc::new(AtomicIsize::new(0));
    let (s, st, nx) = (stop.clone(), stacks.clone(), next.clone());
    std::thread::spawn(move || {
        let mut frames = [0u64; 256];
        let mut ctx = Box::new(Context([0; 1232]));
        while !s.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(2));
            let newer = nx.swap(0, Ordering::Relaxed);
            if newer != 0 {
                // SAFETY: only this thread uses the old handle, and not again after this.
                unsafe { CloseHandle(std::mem::replace(&mut thread, newer)) };
            }
            let mut n = 0;
            // SAFETY: the target is suspended while its stack is read; nothing here allocates.
            unsafe {
                if SuspendThread(thread) == u32::MAX {
                    continue;
                }
                ctx.0.fill(0);
                ctx.0[0x30..0x34].copy_from_slice(&0x10000Bu32.to_le_bytes());
                if GetThreadContext(thread, &mut *ctx) != 0 {
                    while n < frames.len() {
                        let pc = get(&ctx, RIP);
                        if pc == 0 {
                            break;
                        }
                        frames[n] = pc;
                        n += 1;
                        let mut base = 0u64;
                        let entry = RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut());
                        if entry.is_null() {
                            let sp = get(&ctx, RSP);
                            if sp == 0 {
                                break;
                            }
                            set(&mut ctx, RIP, *(sp as *const u64));
                            set(&mut ctx, RSP, sp + 8);
                        } else {
                            let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
                            RtlVirtualUnwind(0, base, pc, entry, &mut *ctx, &mut data, &mut frame, std::ptr::null_mut());
                        }
                    }
                }
                ResumeThread(thread);
            }
            *st.lock().unwrap().entry(frames[..n].to_vec()).or_default() += 1;
        }
    });
    Some(Sampler { stop, next, stacks })
}

impl Sampler {
    /// Goes on with the newest thread of this name (the page that was just opened).
    pub fn retarget(&self, thread_name: &str) {
        if let Some(thread) = find_thread(thread_name) {
            let unused = self.next.swap(thread, Ordering::Relaxed);
            if unused != 0 {
                // SAFETY: the sampling thread never took this handle.
                unsafe { CloseHandle(unused) };
            }
        }
    }

    pub fn write(self, path: &std::path::Path) {
        self.stop.store(true, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let stacks = std::mem::take(&mut *self.stacks.lock().unwrap());
        let mut names = HashMap::<u64, Vec<String>>::new();
        // SAFETY: dbghelp on this process, single-threaded use here.
        unsafe {
            SymSetOptions(0x2 | 0x10);
            SymInitializeW(GetCurrentProcess(), std::ptr::null(), 1);
        }
        let mut out = String::new();
        for (stack, count) in &stacks {
            let mut parts: Vec<String> = Vec::new();
            for pc in stack.iter().rev() {
                for name in names.entry(*pc).or_insert_with(|| symbolize(*pc)).iter() {
                    if parts.last() != Some(name) || name != "?" {
                        parts.push(name.clone());
                    }
                }
            }
            out.push_str(&format!("{} {count}\n", parts.join(";")));
        }
        let _ = std::fs::write(path, out);
    }
}

fn sym_name(sym: &SymbolInfoW) -> String {
    String::from_utf16_lossy(&sym.name[..(sym.name_len as usize).min(512)]).replace(';', ":")
}

fn line_text(line: &LineW64) -> String {
    if line.file.is_null() {
        return String::new();
    }
    // SAFETY: dbghelp returns a NUL-terminated wide string that lives as long as the module.
    let file = unsafe { std::slice::from_raw_parts(line.file, (0..).take_while(|&i| *line.file.add(i) != 0).count()) };
    let file = String::from_utf16_lossy(file);
    format!("@{}:{}", file.rsplit(['\\', '/']).take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/"), line.line)
}

/// Frames for one return address, outermost function first, then its inlined callees.
fn symbolize(pc: u64) -> Vec<String> {
    let addr = pc - 1;
    // SAFETY: dbghelp calls with valid out-structures, on this thread only.
    unsafe {
        let process = GetCurrentProcess();
        let mut sym: Box<SymbolInfoW> = Box::new(std::mem::zeroed());
        let mut frames = Vec::new();
        let inline = SymAddrIncludeInlineTrace(process, addr);
        let (mut ctx, mut index) = (0u32, 0u32);
        if inline > 0 && SymQueryInlineTrace(process, addr, 0, addr, addr, &mut ctx, &mut index) != 0 {
            for i in 0..inline {
                sym.size_of_struct = 88;
                sym.max_name_len = 512;
                let mut disp = 0u64;
                let mut line: LineW64 = std::mem::zeroed();
                line.size = std::mem::size_of::<LineW64>() as u32;
                let mut d32 = 0u32;
                if SymFromInlineContextW(process, addr, ctx + i, &mut disp, &mut *sym) != 0 {
                    let at = if SymGetLineFromInlineContextW(process, addr, ctx + i, 0, &mut d32, &mut line) != 0 { line_text(&line) } else { String::new() };
                    frames.push(sym_name(&sym) + &at);
                }
            }
        }
        sym.size_of_struct = 88;
        sym.max_name_len = 512;
        let mut disp = 0u64;
        let outer = if SymFromAddrW(process, addr, &mut disp, &mut *sym) != 0 {
            let mut line: LineW64 = std::mem::zeroed();
            line.size = std::mem::size_of::<LineW64>() as u32;
            let mut d32 = 0u32;
            let at = if inline == 0 && SymGetLineFromAddrW64(process, addr, &mut d32, &mut line) != 0 { line_text(&line) } else { String::new() };
            sym_name(&sym) + &at
        } else {
            "?".into()
        };
        frames.push(outer);
        frames.reverse();
        frames
    }
}
