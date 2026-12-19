# Browser demo

The real Hogwatch desktop, compiled to WebAssembly and fed the invented data in `engine/src/demo.rs`. It runs on [tools.swampsoft.com/hogwatch](https://tools.swampsoft.com/hogwatch/). It reads nothing from the visitor's computer and makes no requests.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
npm install --global binaryen
python web/build.py OUTPUT_FOLDER
```

The wasm-bindgen version has to match `Cargo.lock`. The output is an ES module with three functions:

| Function | What it does |
| --- | --- |
| `start(canvas, page, theme)` | Runs the app on a canvas. |
| `show(page)` | Opens `dashboard`, `agents`, `room`, `sensors`, `io`, `memory`, `hardware`, `displays` or `configure`. |
| `set_theme(id)` | Switches to a built-in theme. |

What differs from the desktop app: there are no window buttons, settings last until the page closes, and ending a process removes it from the invented list.

The demo uses [Selawik](https://github.com/microsoft/Selawik), which has the same metrics as Segoe UI. Its license is in [`fonts/OFL-Selawik.txt`](fonts/OFL-Selawik.txt).
