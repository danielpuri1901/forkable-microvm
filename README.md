# forkable-microvm

Fork a running microVM on an Apple Silicon Mac.
The copy starts with the same memory and the same registers as the original.
It is written in Rust with no crates.

No results yet.
This file states what will be measured, before the first measurement run.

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
