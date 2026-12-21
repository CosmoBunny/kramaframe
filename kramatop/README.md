# kramatop

`kramatop` is a btop-style terminal system monitor built with [ratatui](https://ratatui.rs) and `kramaframe`. It renders a live dashboard of CPU, memory, networking, GPU and running processes, using animated panels that stay smooth without wasting cycles. It is currently Linux-first, reading its metrics from `/proc`.

## Build & run

From the workspace root:

```sh
cargo run -p kramatop
```

For an optimized binary:

```sh
cargo build --release -p kramatop
./target/release/kramatop
```

## CLI flags

| Flag | Description |
| --- | --- |
| `--interval MS` | Sampling/refresh interval in milliseconds. |
| `--no-animation` | Disable panel animations (static rendering). |
| `--theme N` | Select a color theme by index. |
| `-h`, `--help` | Print help. |
| `-V`, `--version` | Print version. |

## Keys

| Key | Action |
| --- | --- |
| `m` | Open/close the menu. |
| `0` | Toggle the process table. |
| `1` / `5` | Show networking as a panel / graph (press again to hide). |
| `2` / `6` | Show GPU as a panel / graph. |
| `3` / `7` | Show CPU as a panel / graph. |
| `4` / `8` | Show RAM as a panel / graph. |
| `9` | Cycle graph style; also available as menu entry `9` (braille, eighths, quadrants, legacy). |
| `-` / `+` | Slower / faster refresh interval. |
| `h`, `?` | Toggle help. |
| `t` | Cycle theme. |
| `g` | Cycle graph style (braille, eighths, quadrants, legacy). |
| `Alt`+arrows | Move focus to the nearest panel in that direction. |
| `Shift`+arrows | Move the named border one cell; if it is pinned, the opposite edge moves instead. |
| `Shift+Alt`+arrows | Move the focused panel one cell. |
| `x` | Close the focused panel. |
| `Enter` | Run the focused panel's action (detail/graph toggle, or menu for processes). |
| `r` | Reset a manual arrangement back to automatic tiling. |
| Mouse | Click to focus, click `[X]` to close, click `[action]` to toggle, drag edges/corners to resize, drag inside to move. |
| `q`, `Ctrl-C` | Quit. |
| `↑`/`↓`, `Enter` | Navigate and toggle inside the menu. |

Panels tile into an adaptive grid (1 = full width, 2 = side by side,
3 = two on top and one below, 4 = 2x2) and reflow with an animated
shrink/grow when one is toggled. The first resize or move switches to a
free-form arrangement where boxes stay inside the terminal, cannot overlap
their neighbours, and stay edge-to-edge when resized or moved. The focused
panel's title marker animates through `▁▂▃▄▅▆▇█` and drains back down when
focus moves elsewhere; its border uses the accent color.
Each panel box carries its title, an `[X]` close button top-right and a
contextual `[action]` button bottom-right.

CPU, RAM/swap/cache and GPU bars ease from the previous sample to the new one
over one refresh interval, so their transition speed follows `-`/`+`
(100 ms to 5 s). Blocks use eighth-step glyphs (`█▉▊▋▌▍▎▏`) for smooth fills,
and labels are eased from the same values so numbers and bars stay in sync.
Memory sizes and network rates use aligned `K`/`M`/`G`/`T` columns
(`43.4    K`, `222.4   M`) instead of `KiB`/`MiB` suffixes.

## How it stays light

- **procfs sampling** – metrics are read straight from `/proc` on an interval, with no daemon or background collector.
- **Dirty-frame skipping** – frames are only redrawn when something actually changed.
- **Allocation-free rendering** – the hot render path reuses buffers instead of allocating per frame.
- **Idle animations stop** – kramaframe animations come to rest when nothing is happening; even the bar easing redraws only when a visible cell or percentage changes, so an idle monitor costs almost nothing.
- **No stale frames** – every panel clears its own rect before drawing and the frame signature covers every rendered field, so shrinking or switching panels cannot leave ghost content behind.

## Project layout

```
kramatop/
├── src/
│   ├── main.rs          # entry point, CLI parsing, event loop, terminal setup
│   ├── app.rs           # state, panel composition, focus/layout, mouse/keys, frame signature
│   ├── animator.rs      # kramaframe timelines: layout tween, panel fades, overlays, bars
│   ├── bars.rs          # eased bar values driven by the refresh interval
│   ├── config.rs        # runtime options
│   ├── fmt.rs           # allocation-free label formatting
│   ├── history.rs       # ring buffers feeding the graphs
│   ├── layout.rs        # panel set, adaptive tiling, resize/move/drag clamping
│   ├── theme.rs         # color themes and fading
│   ├── metrics/
│   │   ├── mod.rs       # snapshot types and the Metrics trait
│   │   ├── procfs.rs    # Linux /proc sampling
│   │   ├── net.rs       # /proc/net/dev parsing and rates
│   │   └── gpu.rs       # amdgpu / NVIDIA / i915 probes, rate-limited
│   └── ui/
│       ├── mod.rs       # panel dispatch, overlays
│       ├── frame.rs     # panel chrome: title, [X], [action], focus marker
│       ├── bar.rs       # shared block bars
│       ├── cpu.rs       # CPU panel
│       ├── memory.rs    # RAM/swap panel
│       ├── net.rs       # network panel
│       ├── gpu.rs       # GPU panel
│       ├── process.rs   # process table
│       ├── graph.rs     # history graph renderer (braille/blocks)
│       ├── graphs.rs    # the four graph panels
│       ├── menu.rs      # the `m` menu
│       └── help.rs      # animated help overlay
└── Cargo.toml
```
