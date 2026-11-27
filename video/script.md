# LPM demo video script (approved, round 2)

Read at a normal pace. Each beat is one thing on screen plus what you say over
it. `slide:` beats are still images; `run:` beats are real commands typed in
the terminal; `keys:` beats are key presses inside `lpm top`.

---

## 1. Opening

### 1.1
slide: title
Hi, I'm Noor Ibrahim, and this is our OS project, with my teammate Mohamed Azouz. It's called LPM, Linux Process Manager. It's one program, written in Rust. It shows you what's running, lets you kill or pause stuff safely, puts limits on a command, and can watch processes and act on rules.

### 1.2
slide: agenda
Here's the plan. Why we built it, the design, and then mostly the demo, all running for real. Then testing and speed.

## 2. Why we built it

### 2.1
slide: survey-coverage
For phase one we looked at about thirty tools. This chart shows how many of the eight comparison articles from the course cover each tool. Almost all of them are about looking at processes. Very little is about doing something to them safely.

### 2.2
slide: survey-capabilities
The gaps were pretty clear. pkill has no preview, so a loose pattern can kill the wrong thing. Nobody gives you rules like, if this stays above ninety percent CPU for thirty seconds, slow it down. Limiting one command means ulimit or a systemd unit file. And tools show you a Z for zombie, but they don't tell you what to do about it.

### 2.3
slide: survey-gaps
So that's what LPM goes after.

## 3. Design

### 3.1
slide: architecture
Here's the structure. It's built in layers, like the layered approach in chapter two. At the bottom, three modules touch the system: one reads slash proc, one sends signals and changes priority, and one sets limits. Everything above them is pure logic, so we can test it without a real kernel.

### 3.2
slide: pcb
The main idea comes from chapter three, the process control block. The kernel keeps a PCB for every process, and Linux shows most of it as text under slash proc. Our Process type is basically that PCB, field by field.

### 3.3
slide: decisions
Okay, a few design choices. LPM stays in user mode and only uses system calls, like kill and setpriority. So the kernel decides who's allowed to do what, not us. The watchdog rules are policy and the control module is the mechanism, that's policy versus mechanism from chapter two. And we never just trust a PID. We check the start time too, so if the process died and the PID got reused, we don't hit the wrong one.

## 4. Demo: looking at processes

### 4.1
run: lpm list --limit 8
Okay, let's run it. This is lpm list. It's like ps, but the CPU column is what it's using right now, because we take two snapshots and compare them. ps only gives you a lifetime average. That busy one at the top is just a shell loop we named encoder.

### 4.2
slide: states
Quick reminder. Linux shows the state as a letter. R is running, S and D are waiting, T is stopped, and Z is a zombie, finished but not collected yet.

### 4.3
run: lpm list --state Z
You can filter by name, user, state or parent. Here I'm asking for zombies only, so state Z.

### 4.4
run: lpm list --user root --sort mem --limit 3 --json
Same filters, but sorted by memory and printed as JSON. So you can pipe it into a script.

### 4.5
run: lpm tree
This is the process tree, built from each process and its parent, like the fork tree in chapter three. You can see the zombie down here, under a sleep process that never calls wait.

### 4.6
run: lpm info ZOMBIE
And this is lpm info on that zombie. It's grouped the same way as the PCB in the book. Identity, CPU scheduling, memory, accounting, and I/O. And at the bottom it explains the state. Signals won't do anything. Only its parent can clean it up, by calling wait.

### 4.7
run: lpm info ENCODER
Here's info on a normal process, the encoder. Priority shows a hundred twenty, on the zero to one thirty-nine scale, because Linux puts real-time tasks at zero to ninety-nine. And look at Behaviour. It says CPU-bound. We get that from context switches. Most of its switches are involuntary, so its time slice keeps running out. It's only a hint, we never act on it.

## 5. Demo: signals and safety

### 5.1
slide: kill-flow
Now the part we cared about most, doing things safely. Everything gets checked before anything is sent.

### 5.2
run: lpm kill 1
If I try to kill PID one, it refuses and says why. Same for LPM itself, kernel threads, and the shell that started it. And the start time check runs before every signal.

### 5.3
run: lpm kill --name 600 --dry-run
Here's a pattern kill with dry run. It shows exactly what it would hit before it touches anything.

### 5.4
run: lpm kill --name 600
type: n
If I run it for real, it lists all four and asks y or n. I'll say no. In a script with no terminal, it just refuses unless you pass dash dash yes.

### 5.5
run: lpm kill STUBBORN --grace 1
This process ignores SIGTERM. With grace one, LPM sends TERM, waits one second, and since it's still there, it sends KILL. Same idea as deferred versus asynchronous cancellation, you ask nicely first.

### 5.6
run: lpm kill BUILD --tree --dry-run
Now dash dash tree. This kills a process and everything under it, cascading termination from chapter three. Here's the dry run, the parent and its two children.

### 5.7
run: lpm kill BUILD --tree --yes
The tricky part is a parent can fork new children while you're killing it. So first we stop the whole tree so it can't grow. Then we look again for any new kids, send the signal, and continue what we froze.

### 5.8
run: lpm kill ZOMBIE
Killing a zombie doesn't pretend either. It points you at the parent.

### 5.9
run: lpm nice ENCODER 15
Next, priority. I'll set the encoder to nice fifteen. See, zero to fifteen. With CFS it gets a smaller slice of the CPU, but it still runs. It doesn't starve.

## 6. Demo: limits

### 6.1
slide: run-flow
lpm run starts a command with limits. This is fork and exec from chapter three. We fork, set the limits in the child, then exec the command, and the parent waits.

### 6.2
run: lpm run --cpu-time 1 -- sh -c "while :; do :; done"
Here, one second of CPU time. The loop gets SIGXCPU and LPM tells you that's why it died.

### 6.3
run: lpm run --mem 64M -- sh -c "head -c 300000000 /dev/zero | tail -n 1 >/dev/null"
This one's a memory limit. As root it uses a cgroup, memory dot max. The OOM killer stops it at sixty-four megs, and LPM says so.

### 6.4
run: setpriv --reuid=65534 --regid=65534 --clear-groups lpm run --mem 64M -- sh -c "head -c 300000000 /dev/zero | tail -n 1 >/dev/null"
Same command, but as a normal user this time. There's no cgroup we're allowed to use, so it falls back to setrlimit, and it tells you which limit it used. Here tail just runs out of memory.

### 6.5
run: lpm run --max-procs 8 -- sh -c "for i in $(seq 30); do sleep 2 & done; wait"
And this is a fork storm, thirty background jobs. The cgroup's pids max is eight, so the shell can't fork past that, and the rest of the system is fine.

## 7. Demo: the watchdog

### 7.1
run: lpm watch --rule "name=encoder cpu>50 for=2s action=stop" --interval 0.5 --duration 4
The rule says, if the encoder stays above fifty percent CPU for two seconds, stop it. Two seconds, not one sample, because CPU use comes in bursts, the CPU burst cycle from chapter five. And there, at two and a half seconds, it stopped it.

### 7.2
run: lpm list --name encoder
See the state is T now, stopped. It isn't dead.

### 7.3
run: lpm kill ENCODER -s CONT
I can resume it with CONT, and it's back to running.

### 7.4
run: cat rules.txt; lpm watch --rules-file rules.txt --log history.jsonl --interval 0.5 --duration 3
Here's a rules file, one rule per line. This one renices, the gentle option. Actions go from mild to harsh, alert, renice, stop, kill.

### 7.5
run: head -c 600 history.jsonl
And this is the log, one JSON line per sample and per action. A rule fires once per episode, so it won't spam you.

## 8. Demo: the live view

### 8.1
slide: threads
Last, the live view. It uses two threads. One reads slash proc, the other draws the screen and handles keys. They don't share any state, they pass samples through a bounded buffer of size one. So no locks, which means no deadlock. And when you quit, the reader just sees the channel is closed and stops, that's deferred cancellation from chapter four.

### 8.2
run: lpm top
keys: s r r s s s s s s
Here it is, lpm top. It updates every second. I can change the sort with s, and reverse it with r.

### 8.3
keys: / s l e e p Enter t
Slash to filter, here just the sleep processes. And t for tree mode.

### 8.4
keys: / Escape t Home - - z y z y
Minus lowers the nice value by one, you can see NI go down. And z pauses it. Watch the highlight. The encoder drops down the list, but the selection stays on it, so a re-sort can't make you hit the wrong process. Press z again and it's back. All of this goes through the same safety check as the command line.

### 8.5
keys: k n s s Home k
If I press k on a process, it asks first, and I said no. If I pick something protected, like PID one, it refuses right away instead of asking.

## 9. Testing and results

### 9.1
slide: requirements
Phase one listed twelve requirements. All twelve are done, and each one has tests behind it.

### 9.2
slide: tests
We have a hundred fifty-eight automated tests. Unit tests on fixed snapshots, and end-to-end tests that run the real program against real zombies, real stubborn processes and real fork storms. Plus fuzzing, a hundred thousand random inputs to every parser, and none of them crashed it. Line coverage is ninety-two point five percent.

### 9.3
slide: latency
Speed. It grows in a straight line with the number of processes. At two thousand processes we take about twelve milliseconds, and ps takes thirty-two. So we're about two point seven times faster.

### 9.4
slide: overhead
Overhead. Our target was under one percent of one CPU core, watching once a second. The first version missed it, at one point four three percent.

### 9.5
slide: optimization
So we used strace to count the system calls, and we were doing about thirty per process when nine was enough. We fixed three things. The big one, we were reading a whole status file just to get the user, and one stat call on the folder gives you that. That got it to point nine six percent. The live view was redrawing ten times a second for nothing. Fixing that took it from three point two to one point two percent.

### 9.6
slide: bugs
Testing found real bugs too. A fork chain a hundred thousand deep crashed our tree code, so we switched it from recursion to a loop. And an AI code review agent went through everything and found seven defects. The worst one, renice in the live view skipped the safety check, so as root you could have changed PID one. All seven are fixed, each with a test.

## 10. Wrap up

### 10.1
slide: closing
So that's LPM. One binary, and it's safe by default. The report covers what's still missing, like a tiny PID-reuse window that pidfd would close. Thanks for watching.
