# forkable-microvm

**Copies a running virtual machine on a Mac, 6 times faster than a normal copy.**

AI agents often work inside a small virtual machine, so they cannot break the real computer.
Sometimes you want to go back to one moment and try another choice.
For that you need a copy of the machine while it runs.
A normal copy moves all of its memory.
This one shares the memory and copies only the parts that change later.

**Result:** 8 copies took 166 ms in total.
8 normal copies took 988 ms.

**Why Rust:** Rust works close to the hardware, like C, and its compiler catches many memory mistakes.
Amazon uses it for the small virtual machines behind Lambda.
This project talks straight to the virtual machine system of macOS, without extra libraries.

**Limit:** the machine inside is a tiny test program, not Linux.

<details>
<summary>How to run it, all numbers, and how it was tested</summary>

Fork a running microVM on an Apple Silicon Mac.
The copy starts with the same memory and the same registers as the original.
It is written in Rust with no crates.

The idea behind it: fork a sandbox at one step of an agent, take the other action in the copy, compare the two scores, and see if that step decided the run.
This repository builds only the fork and measures what it costs.

<!-- results: written by scripts/report.py -->
**8 forks that each write 64 MB are 6.0 times faster than 8 plain copies.**

| 8 copies of a 512 MB guest, 64 MB written in each | time, median (min to max) | extra physical memory per copy |
|---|---|---|
| fork | 166 ms (154 to 210) | 66 MB |
| plain copy (baseline) | 988 ms (801 to 1428) | 578 MB |

Failure rule: not triggered.
Leak seen: no.
Gain at 64 MB of writes: yes.

![Time of one fork against the MB it writes later](results/chart.svg)

| MB written by each copy | 8 forks, median ms | 8 plain copies, median ms | times faster |
|---|---|---|---|
| 1 | 58 | 1252 | 21.5 |
| 2 | 61 | 803 | 13.1 |
| 4 | 63 | 814 | 12.9 |
| 8 | 73 | 776 | 10.6 |
| 16 | 82 | 846 | 10.3 |
| 32 | 118 | 863 | 7.3 |
| 64 | 166 | 988 | 6.0 |
| 128 | 273 | 1064 | 3.9 |
| 256 | 476 | 1240 | 2.6 |

The original pays too, and the number above does not include it.
Writing 64 MB takes the original 1.4 ms (1.3 to 2.7) with no fork,
and 31.7 ms (29.7 to 51.7) while a fork holds its memory.
The first fork of a run is the slow one: 38 ms (35 to 40) with 64 MB of writes.

Measured on an Apple M2 with 8 GB, macOS 26.5, on 2026-12-28 09:21 UTC.
7 rounds.
The Mac was busy with other work: the 1 minute load average was 6.68 to 9.72.
Raw rows are in [results/forks.csv](results/forks.csv).

## Paper and ours

The paper is picoVMs (arXiv 2612.16603): Linux and KVM on x86, 4 KB pages, a server with 256 GB.
Ours is a tiny guest on a busy laptop with 16 KB pages, so the two columns are not a ranking.

| item | paper | ours | gap |
|---|---|---|---|
| fork of a 512 MB environment | 2.5 ms (Table 3) | 7.3 ms with 1 MB written, new process included | ours starts a new process for every copy |
| writing 64 MB after a fork | 99 ms, against 10 ms before (section 5.3) | 31.7 ms against 1.4 ms for the original, 12.1 ms in the copy | 4 times fewer pages here (16 KB, not 4 KB) |
| memory of one more fork | 0.78 MB idle (section 5.3) | 3 MB with 1 MB written | ours includes a whole host process |
| new random numbers in a copy | reseed by a write to `/dev/urandom` (section 4.3.1) | a generation id and seed in guest memory | ours has no guest kernel |
| exact replay | yes (section 5.4) | not built | |
<!-- end of results -->

## The number

The time for 8 forks of a 512 MB guest, where each copy then writes 64 MB.
The clock starts before the memory is taken and stops when the copy's process has exited.
The 8 copies run one after another.
The script repeats this 7 times and reports the median, the minimum and the maximum.

## The baseline

8 plain copies of all guest memory.
Each copy goes through the same steps as a fork: new process, new VM, same 64 MB of writes.
The only difference is that all 512 MB are copied first.

## The failure rule

The project has failed if one of these is true:

- A write by the original or by a copy can be seen by any other of them.
- The median time for 8 forks is not lower than the median time for 8 plain copies, at 64 MB of writes each.

## Why 64 MB is a realistic write

One fork tries one other action of an agent, so the copy writes what one step writes.
The picoVMs paper uses a 64 MB overwrite to show the cost that copy-on-write delays (arXiv 2612.16603, section 5.3).
The same paper reports the file data that whole tasks write (finding 3).
The median is 0.6 MB and 1.9 MB for its two assistant benchmarks and 132 MB to 429 MB for its coding and terminal benchmarks.
64 MB for one step is far above a whole assistant task.

The four sections above, from "The number" down to here, were committed before the first measurement run (commit `68d31dc`).

## Run it

You need a Mac with Apple Silicon and Rust.
Nothing else is downloaded.

```sh
./scripts/sign.sh                                  # build, then sign for the Hypervisor framework
./target/release/forkable-microvm check            # memory and registers equal right after a fork
./target/release/forkable-microvm isolate          # nobody sees the writes of anybody else
./target/release/forkable-microvm isolate --leak   # the planted bug: this must fail
./target/release/forkable-microvm rng              # equal "random" numbers, and the fix
cargo test --release                               # all of the above as tests
python3 scripts/measure.py                         # measure again and rewrite the results
python3 scripts/report.py --check                  # README numbers match the result files
```

The measurement takes a few minutes and uses a little over 1 GB of memory.

## How it works

macOS does not let a forked process create a VM of its own (it returns `HV_BUSY`).
So every copy is a new process.
The original stops its guest at a hypercall.
It asks the kernel for a copy-on-write handle to guest memory (`mach_make_memory_entry_64`).
It passes the handle to the new process as a registered Mach port.
The new process maps the memory, creates a VM, loads the 41 saved registers and continues.
The kernel copies a page only when one side writes to it.

The planted bug changes one flag, so that the copies get the memory itself and not a copy-on-write view.
`isolate` then reports that the original and the copies see the writes of each other ([results/checks.txt](results/checks.txt) has both runs).

## Two copies draw the same "random" number

The generator state lives in guest memory, so a fork copies it.
Two copies then draw the same numbers, and so does the original.
This matters for IDs, keys and nonces (arXiv 2102.12892).

The fix follows the generation ID from that paper.
The host writes a new generation id and a fresh seed into the memory of each copy before it runs.
The guest checks the id on every draw, and mixes in the seed when the id has changed.
The `rng` command shows the problem first and then the fix.

The fix does not help with a number that was drawn before the fork and not used yet.
The paper calls this a time-of-creation, time-of-use problem (section 3.7).

## What Rust made easier, and where it did not

The host, the guest program and the kernel calls fit in three small files with no crates.
The guest is assembly inside the Rust source, and the linker gives the host its start and end:

```rust
global_asm!(r#"
_guest_start:
0:  hvc  #0            // ask the host for work
    cmp  x0, #1
    ...
_guest_end:
"#);
```

Rust did not help with the part that matters most.
Every Mach and Hypervisor call is `unsafe`, and the compiler cannot see that another process maps the same memory.
A wrong flag compiles fine and leaks, which is exactly the planted bug.
Only the tests catch it.

## Limits

- The guest is a small hand-written program, not Linux. It has one vCPU and no devices.
- SIMD registers are not saved. The guest does not use them.
- The writes go to one block of memory in order. Writes spread over many pages would cost more per MB.
- The original does not write between the forks, except in the one measurement of its cost.
- The copies run one after another. Forks running at the same time were not measured.
- The time includes starting a new process for each copy, for the fork and for the baseline.
- The numbers come from one Mac that was busy with other work. Look at the spread, not only the median.
- Extra memory is the physical footprint that macOS reports for the processes. It is not a measure of the whole system.
- The four tests that need a VM have passed on a real Mac only. GitHub's macOS runner cannot create a VM, so CI skips them and runs the three tests that work without one.

## Similar projects

The first four do much more than this one, and they boot real Linux.
skiff is the closest: its guest is also a small stand-in program.

- [ignition](https://github.com/vadika/ignition): a microVM for Apple Silicon with snapshot, restore and clones.
- [flintvm](https://github.com/codyde/flintvm): Linux microVMs on Apple Silicon, built on ignition and libkrun.
- [amber](https://github.com/lupodevelop/amber): a microVM for arm64 that forks from a warm template.
- [cowsh](https://github.com/suhaibbinyounis/cowsh): Linux on the Mac from copy-on-write snapshots.
- [skiff](https://github.com/codingstark-dev/skiff): a small Rust sandbox that restores VMs from a copy-on-write snapshot.

Their READMEs describe copies made from a saved snapshot or template.
This repository forks a guest that is running, from its live memory, with no snapshot file.
It does only that, and it measures the writes that come after.

## Credits

- Zhong, Liao, Hao, A. Arpaci-Dusseau and R. Arpaci-Dusseau, "PicoVMs: Deterministic, Branchable Agent Environments via Kernel-VMM Co-Design", [arXiv 2612.16603](https://arxiv.org/abs/2612.16603).
- Brooker, Catangiu, Danilov, Graf, MacCarthaigh and Sandu, "Restoring Uniqueness in MicroVM Snapshots", [arXiv 2102.12892](https://arxiv.org/abs/2102.12892).

MIT license.

</details>
