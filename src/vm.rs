//! One vCPU on Apple's Hypervisor framework, and the tiny program it runs.

use std::{arch::global_asm, ffi::c_void, ptr};

#[repr(C)]
struct Exit {
    reason: u32,
    _pad: u32,
    syndrome: u64,
    virtual_address: u64,
    physical_address: u64,
}

#[link(name = "Hypervisor", kind = "framework")]
extern "C" {
    fn hv_vm_create(config: *mut c_void) -> i32;
    fn hv_vm_map(host: *mut c_void, guest: u64, size: usize, flags: u64) -> i32;
    fn hv_vcpu_create(vcpu: *mut u64, exit: *mut *mut Exit, config: *mut c_void) -> i32;
    fn hv_vcpu_run(vcpu: u64) -> i32;
    fn hv_vcpu_get_reg(vcpu: u64, reg: u32, value: *mut u64) -> i32;
    fn hv_vcpu_set_reg(vcpu: u64, reg: u32, value: u64) -> i32;
    fn hv_vcpu_get_sys_reg(vcpu: u64, reg: u16, value: *mut u64) -> i32;
    fn hv_vcpu_set_sys_reg(vcpu: u64, reg: u16, value: u64) -> i32;
}

extern "C" {
    fn sys_icache_invalidate(start: *mut c_void, len: usize);
    static guest_start: u8;
    static guest_end: u8;
}

/// Where guest memory starts, as the guest sees it.
const BASE: u64 = 0x4000_0000;
// Offsets into guest memory.
const CODE: usize = 0x4000;
const PAGE_TABLE: usize = 0x8000;
const RNG_STATE: usize = 0xc000; // [generator state, generation it belongs to]
pub const GENERATION: usize = 0x1_0000; // [generation id, seed], written by the host only
pub const DATA: usize = 0x10_0000; // everything from here is free for the workload

// x0 to x30, PC, FPCR, FPSR, CPSR.
const GENERAL: std::ops::RangeInclusive<u32> = 0..=34;
// SCTLR_EL1, TTBR0_EL1, TCR_EL1, MAIR_EL1, SP_EL1, VBAR_EL1.
const SYSTEM: [u16; 6] = [0xc080, 0xc100, 0xc102, 0xc510, 0xe208, 0xc600];
pub const REGISTERS: usize = 35 + SYSTEM.len();

// The guest asks the host for work with `hvc`. x0 = command, x1..x3 = arguments.
global_asm!(
    r#"
.globl _guest_start
.globl _guest_end
.p2align 2
_guest_start:
0:  hvc  #0
    cmp  x0, #1
    b.eq 1f
    cmp  x0, #2
    b.eq 3f
    b    0b
1:  stp  x3, x3, [x1], #16          // fill [x1, x2) with x3
    cmp  x1, x2
    b.lo 1b
    b    0b
3:  ldp  x4, x5, [x20]              // generator state, generation it belongs to
    ldr  x6, [x21]                  // generation the host announced
    cmp  x5, x6
    b.eq 4f
    ldr  x7, [x21, #8]              // new generation: mix in the new seed
    eor  x4, x4, x7
    mov  x5, x6
4:  ldr  x7, =0x9e3779b97f4a7c15    // splitmix64
    add  x4, x4, x7
    stp  x4, x5, [x20]
    ldr  x7, =0xbf58476d1ce4e5b9
    eor  x0, x4, x4, lsr #30
    mul  x0, x0, x7
    ldr  x7, =0x94d049bb133111eb
    eor  x0, x0, x0, lsr #27
    mul  x0, x0, x7
    eor  x0, x0, x0, lsr #31
    b    0b
.p2align 3
.ltorg
_guest_end:
"#
);

pub fn check(code: i32, what: &str) {
    assert!(code == 0, "{what} failed: {:#x}", code as u32);
}

/// True if this machine lets us create a VM. A process can own only one.
pub fn available() -> bool {
    unsafe { hv_vm_create(ptr::null_mut()) == 0 }
}

pub struct Vm {
    vcpu: u64,
    exit: *mut Exit,
}

impl Vm {
    fn new(ram: *mut u8, size: usize) -> Vm {
        let (mut vcpu, mut exit) = (0, ptr::null_mut());
        unsafe {
            check(hv_vm_create(ptr::null_mut()), "hv_vm_create");
            check(hv_vm_map(ram.cast(), BASE, size, 7), "hv_vm_map"); // read, write, execute
            check(hv_vcpu_create(&mut vcpu, &mut exit, ptr::null_mut()), "hv_vcpu_create");
        }
        Vm { vcpu, exit }
    }

    /// Puts the program into empty memory and runs it up to its first `hvc`.
    pub fn boot(ram: *mut u8, size: usize) -> Vm {
        unsafe {
            let len = (&guest_end as *const u8).offset_from(&guest_start) as usize;
            ptr::copy_nonoverlapping(&guest_start, ram.add(CODE), len);
            sys_icache_invalidate(ram.add(CODE).cast(), len);
            // One 1 GB block that maps the guest's addresses to themselves, as normal
            // cached memory. Without it every access is uncached and writes crawl.
            let entry = BASE | 1 | (3 << 8) | (1 << 10);
            *(ram.add(PAGE_TABLE) as *mut u64).add((BASE >> 30) as usize) = entry;
            ptr::write_bytes(ram.add(RNG_STATE), 0, 16);
            ptr::write_bytes(ram.add(GENERATION), 0, 16);
        }
        let vm = Vm::new(ram, size);
        vm.set(31, BASE + CODE as u64); // PC
        vm.set(34, 0x3c5); // CPSR: EL1, interrupts masked
        vm.set(20, BASE + RNG_STATE as u64);
        vm.set(21, BASE + GENERATION as u64);
        vm.set_system(SYSTEM[3], 0xff); // MAIR: attribute 0 = write-back memory
        vm.set_system(SYSTEM[2], 32 | 1 << 8 | 1 << 10 | 3 << 12 | 1 << 23); // TCR: 32 bit, cached walks
        vm.set_system(SYSTEM[1], BASE + PAGE_TABLE as u64);
        let sctlr = vm.system(SYSTEM[0]);
        vm.set_system(SYSTEM[0], sctlr | 1 | 1 << 2 | 1 << 12); // MMU, data and instruction cache
        vm.run();
        vm
    }

    /// A new VM over `ram` that continues from saved registers.
    pub fn resume(ram: *mut u8, size: usize, registers: &[u64]) -> Vm {
        let vm = Vm::new(ram, size);
        for (reg, value) in GENERAL.zip(registers) {
            vm.set(reg, *value);
        }
        for (reg, value) in SYSTEM.iter().zip(&registers[35..]) {
            vm.set_system(*reg, *value);
        }
        vm
    }

    pub fn registers(&self) -> Vec<u64> {
        let general = GENERAL.map(|reg| {
            let mut value = 0;
            check(unsafe { hv_vcpu_get_reg(self.vcpu, reg, &mut value) }, "get register");
            value
        });
        general.chain(SYSTEM.iter().map(|reg| self.system(*reg))).collect()
    }

    fn set(&self, reg: u32, value: u64) {
        check(unsafe { hv_vcpu_set_reg(self.vcpu, reg, value) }, "set register");
    }

    fn system(&self, reg: u16) -> u64 {
        let mut value = 0;
        check(unsafe { hv_vcpu_get_sys_reg(self.vcpu, reg, &mut value) }, "get system register");
        value
    }

    fn set_system(&self, reg: u16, value: u64) {
        check(unsafe { hv_vcpu_set_sys_reg(self.vcpu, reg, value) }, "set system register");
    }

    /// Runs the guest until its next `hvc` and returns x0.
    fn run(&self) -> u64 {
        unsafe {
            check(hv_vcpu_run(self.vcpu), "hv_vcpu_run");
            let exit = &*self.exit;
            assert!(
                exit.reason == 1 && exit.syndrome >> 26 == 0x16, // exception, class HVC
                "unexpected exit {} {:#x} at {:#x}",
                exit.reason,
                exit.syndrome,
                exit.physical_address
            );
            let mut x0 = 0;
            check(hv_vcpu_get_reg(self.vcpu, 0, &mut x0), "get x0");
            x0
        }
    }

    fn call(&self, command: u64, args: [u64; 3]) -> u64 {
        for (reg, value) in [command, args[0], args[1], args[2]].into_iter().enumerate() {
            self.set(reg as u32, value);
        }
        self.run()
    }

    /// The guest writes `value` into every 8 bytes of `offset..offset + len`.
    pub fn fill(&self, offset: usize, len: usize, value: u64) {
        assert!(len > 0 && len.is_multiple_of(16));
        let start = BASE + offset as u64;
        self.call(1, [start, start + len as u64, value]);
    }

    /// The guest draws a number from the generator that lives in its memory.
    pub fn draw(&self) -> u64 {
        self.call(2, [0; 3])
    }
}
