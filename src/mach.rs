//! Handing memory to a fresh process: Mach memory entries and registered ports.
//! macOS has no way for a forked child to create its own VM (it gets HV_BUSY),
//! so every copy is a new process.

use crate::vm::check;
use std::{
    ffi::{c_char, c_void, CString},
    ptr,
};

extern "C" {
    static mach_task_self_: u32;
    fn mach_make_memory_entry_64(task: u32, size: *mut u64, address: u64, flags: i32, entry: *mut u32, parent: u32) -> i32;
    fn mach_vm_map(
        task: u32,
        address: *mut u64,
        size: u64,
        mask: u64,
        flags: i32,
        entry: u32,
        offset: u64,
        copy: u32,
        current: i32,
        maximum: i32,
        inherit: u32,
    ) -> i32;
    fn mach_ports_lookup(task: u32, ports: *mut *mut u32, count: *mut u32) -> i32;
    fn mach_port_deallocate(task: u32, port: u32) -> i32;
    fn posix_spawnattr_init(attr: *mut *mut c_void) -> i32;
    fn posix_spawnattr_destroy(attr: *mut *mut c_void) -> i32;
    fn posix_spawnattr_set_registered_ports_np(attr: *mut *mut c_void, ports: *const u32, count: u32) -> i32;
    fn posix_spawn(
        pid: *mut i32,
        path: *const c_char,
        actions: *const c_void,
        attr: *const *mut c_void,
        argv: *const *const c_char,
        env: *const *const c_char,
    ) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn mmap(address: *mut c_void, len: usize, protection: i32, flags: i32, fd: i32, offset: i64) -> *mut c_void;
    fn munmap(address: *mut c_void, len: usize) -> i32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
    fn getentropy(buffer: *mut c_void, len: usize) -> i32;
    fn getpid() -> i32;
    fn clock_gettime_nsec_np(clock: u32) -> u64;
}

/// How another process gets to see a range of memory.
#[derive(Clone, Copy, PartialEq)]
pub enum View {
    /// A private copy-on-write view. This is the fork.
    CopyOnWrite,
    /// The same memory. Right for the control page and the plain copy,
    /// and the planted bug when used for a fork.
    Shared,
}

pub fn now_ns() -> u64 {
    unsafe { clock_gettime_nsec_np(8) } // CLOCK_UPTIME_RAW, the same in every process
}

/// Zeroed, page-aligned memory.
pub fn allocate(size: usize) -> *mut u8 {
    // read and write, private anonymous
    let at = unsafe { mmap(ptr::null_mut(), size, 3, 0x1002, -1, 0) };
    assert!(at as isize != -1, "mmap of {size} bytes failed");
    at.cast()
}

pub fn free(at: *mut u8, size: usize) {
    check(unsafe { munmap(at.cast(), size) }, "munmap");
}

/// A port that stands for `size` bytes at `address`.
pub fn entry(address: *mut u8, size: usize, view: View) -> u32 {
    let flags = match view {
        View::CopyOnWrite => 0x20_0000, // MAP_MEM_VM_COPY
        View::Shared => 0x40_0000,      // MAP_MEM_VM_SHARE
    } | 3;
    let (mut len, mut port) = (size as u64, 0);
    check(unsafe { mach_make_memory_entry_64(mach_task_self_, &mut len, address as u64, flags, &mut port, 0) }, "make memory entry");
    assert_eq!(len, size as u64, "the memory entry is shorter than the memory");
    port
}

pub fn release(port: u32) {
    check(unsafe { mach_port_deallocate(mach_task_self_, port) }, "release port");
}

/// The ports our parent registered for us.
pub fn inherited_ports() -> [u32; 2] {
    let (mut ports, mut count) = (ptr::null_mut(), 0);
    check(unsafe { mach_ports_lookup(mach_task_self_, &mut ports, &mut count) }, "look up ports");
    assert!(count >= 2);
    unsafe { [*ports, *ports.add(1)] }
}

pub fn map(port: u32, size: usize, view: View) -> *mut u8 {
    let mut address = 0;
    let copy = (view == View::CopyOnWrite) as u32;
    // VM_FLAGS_ANYWHERE, read and write, not inherited
    check(unsafe { mach_vm_map(mach_task_self_, &mut address, size as u64, 0, 1, port, 0, copy, 3, 3, 2) }, "map memory entry");
    address as *mut u8
}

/// Starts this program again with `args`, holding `ports`.
pub fn spawn(args: &[String], ports: [u32; 2]) -> i32 {
    let me = CString::new(std::env::current_exe().unwrap().into_os_string().into_encoded_bytes()).unwrap();
    let args: Vec<CString> = args.iter().map(|a| CString::new(a.as_str()).unwrap()).collect();
    let argv: Vec<*const c_char> = [me.as_ptr()].into_iter().chain(args.iter().map(|a| a.as_ptr())).chain([ptr::null()]).collect();
    let (mut pid, mut attr) = (0, ptr::null_mut());
    unsafe {
        check(posix_spawnattr_init(&mut attr), "spawn attributes");
        check(posix_spawnattr_set_registered_ports_np(&mut attr, ports.as_ptr(), 2), "register ports");
        check(posix_spawn(&mut pid, me.as_ptr(), ptr::null(), &attr, argv.as_ptr(), [ptr::null()].as_ptr()), "spawn");
        posix_spawnattr_destroy(&mut attr);
    }
    pid
}

/// Waits for a child. Panics if it did not exit cleanly.
pub fn wait(pid: i32) {
    let mut status = 0;
    assert_eq!(unsafe { waitpid(pid, &mut status, 0) }, pid);
    assert_eq!(status, 0, "the copy failed");
}

/// Panics if a child that should still be running has ended.
pub fn assert_running(pid: i32) {
    let mut status = 0;
    // 1 is WNOHANG
    assert_eq!(unsafe { waitpid(pid, &mut status, 1) }, 0, "the copy ended early");
}

/// Physical memory charged to this process, in bytes.
pub fn footprint() -> u64 {
    let mut info = [0u64; 32];
    check(unsafe { proc_pid_rusage(getpid(), 0, info.as_mut_ptr()) }, "proc_pid_rusage");
    info[9] // ri_phys_footprint
}

pub fn random_seed() -> u64 {
    let mut seed = 0u64;
    check(unsafe { getentropy((&mut seed as *mut u64).cast(), 8) }, "getentropy");
    seed
}
