//! Fork a running microVM, check that the copy is right, and measure what it costs.

mod mach;
mod vm;

use mach::View;
use std::{
    sync::atomic::{AtomicU64, Ordering::SeqCst},
    time::Duration,
};
use vm::{Vm, DATA, GENERATION, REGISTERS};

const MB: usize = 1 << 20;
const USAGE: &str = "usage: forkable-microvm probe
       forkable-microvm check   [--no-vm]
       forkable-microvm isolate [--leak] [--no-vm]
       forkable-microvm rng
       forkable-microvm bench <fork|copy|original> <guest MB> <write MB> <forks>";

// The control page is how the original and its copies talk. Each copy has 64 words.
const CONTROL: usize = 16384;
const READY: usize = 0;
const GO: usize = 1;
const DONE: usize = 2;
const RESULT: usize = 8;
const SEED: usize = 4;

struct Control(*mut u8);

impl Control {
    fn word(&self, slot: usize, index: usize) -> &AtomicU64 {
        assert!(slot < CONTROL / 512 && index < 64);
        unsafe { &*(self.0 as *const AtomicU64).add(slot * 64 + index) }
    }
    fn get(&self, slot: usize, index: usize) -> u64 {
        self.word(slot, index).load(SeqCst)
    }
    fn put(&self, slot: usize, index: usize, value: u64) {
        self.word(slot, index).store(value, SeqCst)
    }
    /// Waits until another process sets a flag.
    fn wait(&self, slot: usize, index: usize, alive: Option<i32>) {
        let deadline = mach::now_ns() + 30_000_000_000;
        while self.get(slot, index) == 0 {
            assert!(mach::now_ns() < deadline, "timed out");
            if let Some(pid) = alive {
                // The flag may have been set just before the process ended.
                if self.get(slot, index) == 0 {
                    mach::assert_running(pid);
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Guest memory, and the VM over it unless we run without one.
struct Guest {
    ram: *mut u8,
    size: usize,
    vm: Option<Vm>,
}

impl Guest {
    /// Every page gets its own content, so nothing is a free page of zeros.
    fn new(size: usize, with_vm: bool) -> Guest {
        let ram = mach::allocate(size);
        let mut x = 0x1234_5678_9abc_def1u64;
        for offset in (0..size).step_by(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            unsafe { *(ram.add(offset) as *mut u64) = x };
        }
        let vm = with_vm.then(|| Vm::boot(ram, size));
        Guest { ram, size, vm }
    }

    fn read(&self, offset: usize) -> u64 {
        unsafe { (self.ram.add(offset) as *const u64).read_volatile() }
    }

    /// The guest writes, or the host does when there is no VM.
    fn fill(&self, offset: usize, len: usize, value: u64) {
        match &self.vm {
            Some(vm) => vm.fill(offset, len, value),
            None => (offset..offset + len)
                .step_by(8)
                .for_each(|at| unsafe { (self.ram.add(at) as *mut u64).write_volatile(value) }),
        }
    }

    fn hash(&self) -> u64 {
        (0..self.size).step_by(8).fold(0xcbf2_9ce4_8422_2325, |h, at| (h ^ self.read(at)).wrapping_mul(0x100_0000_01b3))
    }

    fn registers(&self) -> Vec<u64> {
        self.vm.as_ref().map_or_else(|| vec![0; REGISTERS], Vm::registers)
    }
}

/// Starts a new process that continues `guest` from the memory behind `memory`.
/// The caller releases `memory` after the process has ended.
fn start_copy(guest: &Guest, control: &Control, slot: usize, task: &str, memory: u32, view: View) -> i32 {
    for (i, value) in guest.registers().into_iter().enumerate() {
        control.put(slot, RESULT + i, value);
    }
    let page = mach::entry(control.0, CONTROL, View::Shared);
    let copy_on_write = (view == View::CopyOnWrite) as u8;
    let with_vm = guest.vm.is_some() as u8;
    let args = ["child".into(), task.into(), slot.to_string(), guest.size.to_string(), copy_on_write.to_string(), with_vm.to_string()];
    let pid = mach::spawn(&args, [memory, page]);
    mach::release(page);
    pid
}

/// The fork. With `View::Shared` it is the planted bug.
fn fork(guest: &Guest, control: &Control, slot: usize, task: &str, view: View) -> (i32, u32) {
    let memory = mach::entry(guest.ram, guest.size, view);
    (start_copy(guest, control, slot, task, memory, view), memory)
}

fn child(args: &[String]) {
    let (task, rest) = (args[0].as_str(), &args[1..]);
    let number = |i: usize| rest[i].parse::<usize>().unwrap();
    let (slot, size, copy_on_write, with_vm) = (number(0), number(1), number(2) == 1, number(3) == 1);
    let [memory, page] = mach::inherited_ports();
    let control = Control(mach::map(page, CONTROL, View::Shared));
    let ram = mach::map(memory, size, if copy_on_write { View::CopyOnWrite } else { View::Shared });
    let registers: Vec<u64> = (0..REGISTERS).map(|i| control.get(slot, RESULT + i)).collect();
    let guest = Guest { ram, size, vm: with_vm.then(|| Vm::resume(ram, size, &registers)) };

    match task {
        // Report what the copy looks like before it runs.
        "check" => {
            control.put(slot, 3, guest.hash());
            for (i, value) in guest.registers().into_iter().enumerate() {
                control.put(slot, RESULT + i, value);
            }
        }
        // Write, wait until everyone has written, then look.
        "isolate" => {
            guest.fill(SHARED_SPOT, 16, slot as u64);
            guest.fill(own_spot(slot), 16, slot as u64);
            control.put(slot, READY, 1);
            control.wait(slot, GO, None);
            control.put(slot, RESULT, guest.read(SHARED_SPOT));
            for other in 0..ACTORS {
                control.put(slot, RESULT + 1 + other, guest.read(own_spot(other)));
            }
        }
        // Draw numbers. A generation id of 0 means the host announced nothing.
        "rng" => {
            let generation = control.get(slot, SEED);
            if generation != 0 {
                unsafe {
                    let page = ram.add(GENERATION) as *mut u64;
                    page.write_volatile(generation);
                    page.add(1).write_volatile(control.get(slot, SEED + 1));
                }
            }
            for i in 0..DRAWS {
                control.put(slot, RESULT + i, guest.vm.as_ref().unwrap().draw());
            }
        }
        // The later writes of a real step.
        "bench" => {
            let len = control.get(slot, SEED) as usize;
            let start = mach::now_ns();
            if len > 0 {
                guest.fill(DATA, len, slot as u64 + 1);
            }
            control.put(slot, 3, mach::now_ns() - start);
            control.put(slot, SEED + 1, mach::footprint());
        }
        other => panic!("unknown task {other}"),
    }
    control.put(slot, DONE, 1);
}

fn verdict(ok: bool, what: &str) -> bool {
    println!("{} {what}", if ok { "PASS" } else { "FAIL" });
    ok
}

/// Right after a fork, before either side runs: same memory, same registers.
fn check(view: View, with_vm: bool) -> bool {
    let guest = Guest::new(64 * MB, with_vm);
    let control = Control(mach::allocate(CONTROL));
    let (hash, registers) = (guest.hash(), guest.registers());
    let (pid, memory) = fork(&guest, &control, 1, "check", view);
    mach::wait(pid);
    mach::release(memory);
    let copied: Vec<u64> = (0..REGISTERS).map(|i| control.get(1, RESULT + i)).collect();
    let same_memory = verdict(control.get(1, 3) == hash, &format!("memory hash equal after fork ({hash:#018x})"));
    let same_registers = verdict(copied == registers, &format!("{REGISTERS} registers equal after fork"));
    same_memory && same_registers
}

const ACTORS: usize = 3; // the original is 0, the copies are 1 and 2
const SHARED_SPOT: usize = DATA;
fn own_spot(actor: usize) -> usize {
    DATA + (1 + actor) * MB
}

/// Everyone writes the same address and one address of their own. Each must see
/// its own value at the first and the old content at the others' addresses.
fn isolate(view: View, with_vm: bool) -> bool {
    let guest = Guest::new(64 * MB, with_vm);
    let control = Control(mach::allocate(CONTROL));
    let before: Vec<u64> = (0..ACTORS).map(|a| guest.read(own_spot(a))).collect();
    let copies: Vec<(usize, i32, u32)> = (1..ACTORS)
        .map(|slot| {
            let (pid, memory) = fork(&guest, &control, slot, "isolate", view);
            (slot, pid, memory)
        })
        .collect();
    for &(slot, pid, _) in &copies {
        control.wait(slot, READY, Some(pid));
    }
    // The original writes after both copies exist and have written.
    guest.fill(SHARED_SPOT, 16, 100);
    guest.fill(own_spot(0), 16, 100);
    for &(slot, ..) in &copies {
        control.put(slot, GO, 1);
    }
    for &(_, pid, memory) in &copies {
        mach::wait(pid);
        mach::release(memory);
    }
    let mut ok = true;
    for actor in 0..ACTORS {
        let own = if actor == 0 { 100 } else { actor as u64 };
        let seen = |i: usize| match actor {
            0 if i == 0 => guest.read(SHARED_SPOT),
            0 => guest.read(own_spot(i - 1)),
            _ => control.get(actor, RESULT + i),
        };
        let name = if actor == 0 { "original".into() } else { format!("copy {actor}") };
        ok &= verdict(seen(0) == own, &format!("{name} sees its own write at the shared address (saw {:#x})", seen(0)));
        for other in (0..ACTORS).filter(|&o| o != actor) {
            ok &= verdict(seen(1 + other) == before[other], &format!("{name} does not see the write of actor {other}"));
        }
    }
    ok
}

const DRAWS: usize = 3;

/// Two copies of one generator, first as they are, then with a new generation id.
fn rng() -> bool {
    let guest = Guest::new(64 * MB, true);
    let control = Control(mach::allocate(CONTROL));
    guest.vm.as_ref().unwrap().draw(); // the generator has a history before the fork
    let draws = |slot: usize, generation: u64| -> Vec<u64> {
        control.put(slot, SEED, generation);
        control.put(slot, SEED + 1, mach::random_seed());
        let (pid, memory) = fork(&guest, &control, slot, "rng", View::CopyOnWrite);
        mach::wait(pid);
        mach::release(memory);
        (0..DRAWS).map(|i| control.get(slot, RESULT + i)).collect()
    };
    let (a, b) = (draws(1, 0), draws(2, 0));
    println!("no generation id:  copy 1 {a:x?}\n                   copy 2 {b:x?}");
    let (c, d) = (draws(3, 1), draws(4, 2));
    println!("new generation id: copy 1 {c:x?}\n                   copy 2 {d:x?}");
    let original: Vec<u64> = (0..DRAWS).map(|_| guest.vm.as_ref().unwrap().draw()).collect();
    let problem = verdict(a == b && a == original, "without a generation id the copies and the original draw the same numbers");
    let fix = verdict(c.iter().zip(&d).all(|(x, y)| x != y) && c != original && d != original, "with a new generation id they all draw different numbers");
    problem && fix
}

/// One line of CSV per fork: mode, guest MB, write MB, fork, three times in ns, extra bytes.
///
/// `fork` is a copy-on-write fork. `copy` does the same steps but copies all of
/// guest memory first. `original` leaves the copies out and times what the
/// original pays to write while a fork holds its memory (`prepare` is 1), or
/// with no fork at all (`prepare` is 0).
fn bench(mode: &str, guest_mb: usize, write_mb: usize, forks: usize) {
    assert!(guest_mb <= 512 && DATA + write_mb * MB <= guest_mb * MB, "guest is at most 512 MB and must hold the writes");
    let guest = Guest::new(guest_mb * MB, true);
    let control = Control(mach::allocate(CONTROL));
    let len = write_mb * MB;
    let row = |i: usize, prepare: u64, total: u64, write: u64, bytes: u64| {
        println!("{mode},{guest_mb},{write_mb},{i},{prepare},{total},{write},{bytes}")
    };
    if mode == "original" {
        let vm = guest.vm.as_ref().unwrap();
        vm.fill(DATA, len, 1); // the first write is not timed
        for i in 0..forks * 2 {
            let held = (i % 2 == 1).then(|| mach::entry(guest.ram, guest.size, View::CopyOnWrite));
            let start = mach::now_ns();
            vm.fill(DATA, len, i as u64);
            let write = mach::now_ns() - start;
            row(i, held.is_some() as u64, write, write, 0);
            held.into_iter().for_each(mach::release);
        }
        return;
    }
    assert!(mode == "fork" || mode == "copy", "{USAGE}");
    for i in 0..forks {
        let slot = 1 + i % 8;
        control.put(slot, SEED, len as u64);
        let parent_before = mach::footprint();
        let start = mach::now_ns();
        let (memory, plain, view) = if mode == "fork" {
            (mach::entry(guest.ram, guest.size, View::CopyOnWrite), None, View::CopyOnWrite)
        } else {
            let plain = mach::allocate(guest.size);
            unsafe { std::ptr::copy_nonoverlapping(guest.ram, plain, guest.size) };
            (mach::entry(plain, guest.size, View::Shared), Some(plain), View::Shared)
        };
        let prepare = mach::now_ns() - start;
        let parent_extra = mach::footprint().saturating_sub(parent_before);
        let pid = start_copy(&guest, &control, slot, "bench", memory, view);
        mach::wait(pid);
        mach::release(memory);
        plain.into_iter().for_each(|at| mach::free(at, guest.size));
        let total = mach::now_ns() - start;
        // Extra physical memory: what the original grew by, plus the whole copy process.
        row(i, prepare, total, control.get(slot, 3), parent_extra + control.get(slot, SEED + 1));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let view = if flag("--leak") { View::Shared } else { View::CopyOnWrite };
    let ok = match args.first().map(String::as_str) {
        Some("probe") => verdict(vm::available(), "this machine can create a VM"),
        Some("child") => return child(&args[1..]),
        Some("check") => check(view, !flag("--no-vm")),
        Some("isolate") => isolate(view, !flag("--no-vm")),
        Some("rng") => rng(),
        Some("bench") if args.len() == 5 => {
            let number = |i: usize| args[i].parse().expect(USAGE);
            return bench(&args[1], number(2), number(3), number(4));
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    std::process::exit(!ok as i32);
}
