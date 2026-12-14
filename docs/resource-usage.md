# Vibebar resource measurements

**13 December 2026** · Sway · 5120 × 1440 at scale 1 · 16 logical CPUs · AMD GPU

## Running desktop

The previously installed executable and the optimized build each ran for a 120-second sample on the same desktop. Both had one registered MPRIS player, one registered StatusNotifierItem and the default GTK renderer. The optimized build kept the existing 24 px layout and two-second CPU/GPU refresh.

| Vibebar process | Original | Updated | Reduction |
| --- | ---: | ---: | ---: |
| CPU time | 143.46 ms | 77.70 ms | 46% |
| Share of one logical CPU | 0.120% | 0.065% | 46% |
| Read system calls | 4,670 | 1,400 | 70% |
| Times scheduled | 1,015 | 334 | 67% |
| Threads after warmup | 33 | 16 | 52% |
| Tokio workers | 16 | 2 | 88% |
| PulseAudio connections | 2 | 1 | 50% |

CPU time comes from per-thread scheduler counters for tasks present at both ends of each interval. Figures cover Vibebar alone. Session activity, device notifications and player count affect the results.

Extending the updated build's sample to four minutes yielded 151.57 ms of CPU time (0.063% of one logical CPU). The sensor thread used 97.89 ms and the GTK thread used 52.58 ms. This leaves hardware sampling as the largest recurring cost. A separate four-minute sample of the original build started with two players and used 0.155% of one logical CPU.

| Memory snapshot | Original | Updated |
| --- | ---: | ---: |
| Proportional set size (PSS) | 51.4 MiB | 40.9 MiB |
| Anonymous PSS | 27.5 MiB | 17.0 MiB |
| Resident set size (RSS) | 108.8 MiB | 96.0 MiB |
| Driver-reported resident VRAM | 51.2 MiB | 25.1 MiB |

The original process had run for hours and the updated process was freshly started. The difference includes prior activity and graphics caches. The controlled tray test below is a better measure of how menu use affects graphics memory. No power consumption was measured.

## Headless comparison

Each run used a private Sway compositor, a private D-Bus and one or two 5120 × 1440 outputs at scale 1. GTK chose its default renderer. Both builds had XEmbed inactive, a stub update checker, no audio server, no players and a blocked AQI endpoint. The original build ran first on one display and second on two displays. Separate interaction tests used a synthetic pointer on private displays.

| Outputs | Build | Read calls in 22 s | CPU in 22 s | CPU during 60 workspace changes |
| ---: | --- | ---: | ---: | ---: |
| 1 | Original | 847 | 22.1 ms | 40.5 ms |
| 1 | Updated | 259 | 14.1 ms | 34.7 ms |
| 2 | Original | 1,694 | 47.3 ms | 83.9 ms |
| 2 | Updated | 261 | 16.5 ms | 49.6 ms |

These are short runs after startup. CPU varies with GPU driver timing and what the sensors display. The more repeatable result is that adding a second display hardly changes the number of reads. The update checker, sensor reads, network observer, media observer, AQI client and audio connection are shared.

The workspace burst took about 6.5 seconds. Although CPU time fell in both cases, the bar was scheduled more often during the single-display burst (657 to 741 times). On two displays the count fell from 1,089 to 781.

On the test machine the sampler holds 21 read-only sysfs files open, including 16 per-core frequency files. A [read at offset zero](https://docs.kernel.org/filesystems/sysfs.html#reading-writing-attribute-data) refreshes the kernel value. A local probe of all 16 frequencies took a median 164 µs of CPU time when reopening the files and 26 µs when reusing the handles.

## Interaction checks

### Network

A trace of file opens showed zero reads of `/proc/net/dev` while the popover was closed. Opening it caused a baseline read, another after about 350 ms, then one per second. Closing the popover stopped reads every time. Linux provides [cumulative interface counters](https://docs.kernel.org/networking/statistics.html). The [link speed attribute](https://www.kernel.org/doc/Documentation/ABI/testing/sysfs-class-net) describes the negotiated rate.

### Tray

With a ten-entry synthetic SNI menu, the original build grew from 25.1 to 72.5 MiB of reported VRAM after 56 selections. The updated build settled at 25.2 MiB after warmup and held that through 200 selections and another minute idle. The first menu still allocates graphics resources. Selecting a submenu item, clicking outside or removing an open item released the menu tree. The bar does not request keyboard focus. In headless Sway, Escape did not dismiss the menu in either build.

### Audio and media

Two displays shared one PulseAudio connection. Tests with virtual PipeWire devices covered mute, switching the default device and reconnecting after a server restart. With the server absent at startup, both original audio threads panicked. The updated observer stayed alive and retried with backoff.

A simulated player that supported only individual property reads received one startup read for status and one for metadata. Three batches of 1,000 metadata signals increased anonymous PSS by 96 KiB in one run. There were no periodic property reads.

### Displays and controls

Workspace focus events and clicks worked over Sway, niri and Hyprland IPC. An icon with differently colored pixmap sizes verified scale changes from 1× to 2× and back. Both outputs shared one update check and one startup AQI connection attempt. The update button refreshed both displays after the terminal stand-in exited.

The release took over the original process's application name and SNI watcher in a private session. `SIGUSR2` restarted the bar. Both builds logged an occasional GDK warning about duplicate frame presentation times in headless popup tests. The desktop sample showed no such warnings.

### Laptop services

Simulated NetworkManager access points exercised roaming, signal strength, service restarts, disconnection and the `iwgetid` fallback. Temporary battery and backlight files exercised capacity updates and inotify. Both current and legacy power-profile services were simulated. Testing with physical laptop hardware remains open.

## Repeating a desktop sample

Build the release, let the initial update check finish and keep the number of displays and media players consistent between runs. Take one snapshot at the start and a second after 120 or 240 seconds. Check that the PID and executable have stayed the same.

| Counter | Source | Interpretation |
| --- | --- | --- |
| CPU | First field of each `/proc/PID/task/TID/schedstat` | Sum elapsed task CPU nanoseconds and divide by elapsed wall nanoseconds for the fraction of one logical CPU. |
| Scheduling | Third field of each task's `schedstat` | Difference in times scheduled. This cannot measure hardware wakeups or energy. |
| Reads | `syscr` in `/proc/PID/io` | Read system calls, including reads from cached and virtual files. |
| Memory | `Pss`, `Pss_Anon` and `Rss` in `/proc/PID/smaps_rollup` | PSS apportions shared pages. RSS includes them in full. |
| Graphics memory | `drm-resident-vram` in `/proc/PID/fdinfo/*` | Driver-reported residency. Record it separately from process memory. |

For background see [Linux process counters](https://docs.kernel.org/filesystems/proc.html), [scheduler statistics](https://docs.kernel.org/scheduler/sched-stats.html) and [DRM client accounting](https://docs.kernel.org/gpu/drm-usage-stats.html).
