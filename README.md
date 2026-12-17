# Missile USB

A Rust and GPUI 0.3 desktop app for the Dream Cheeky USB desk toy. The interface follows [ContentView.swift](https://github.com/davidfekke/missileUSB/blob/main/MissileUSB/ContentView.swift). The USB implementation ports [AirCannon.swift](https://github.com/davidfekke/missileUSB/blob/main/MissileUSB/AirCannon.swift) and [CannonDirection.swift](https://github.com/davidfekke/missileUSB/blob/main/MissileUSB/CannonDirection.swift) to the Rust [hidapi](https://docs.rs/hidapi/) crate.

## Run

Install [Rust with rustup](https://rustup.rs/) and the [GPUI build prerequisites](https://gpui.rs/docs/installation/) for your platform. The project pins Rust 1.100.1 in `rust-toolchain.toml`. Run the commands below from the project root.

| Command | Behavior |
| --- | --- |
| `cargo run --locked --release -- --preview` | Open the UI with USB discovery and communication disabled |
| `cargo run --locked --release` | Start the app with local USB access enabled |
| `cargo test --locked` | Run unit tests with simulated HID reports and no device access |

The title bar shows the current connection state. The buttons dim while USB is unavailable. A short summary of the most recent USB error stays below the heading after reconnection until you select **Dismiss**. Preview mode labels the controls as offline and keeps the animations available.

Discovery retries once per second while disconnected. The app expects one matching device and drops input received while disconnected. Your account needs permission to access the HID device. On Linux this includes read and write access to the corresponding hidraw device.

The app follows the system appearance. Add `--light` or `--dark` after Cargo's `--` separator to override it.

| Interaction | Result |
| --- | --- |
| Tab or Shift+Tab | Move keyboard focus |
| Space or Return | Activate the focused button. With no button focused, Return activates the default Fire button |
| Escape or switching to another window | Cancel the current operation |
| Command+T on Mac or Ctrl+T elsewhere | Switch themes |
| Command+Shift+T or Ctrl+Shift+T | Follow system appearance again |
| Command+W or Ctrl+W | Close the window |

## Native builds

- **macOS** · Run `sh macos/bundle.sh` to create `target/release/Missile USB.app`. The bundle has an ad hoc signature for local use.
- **Windows** · Use the MSVC Rust toolchain, Visual Studio C++ build tools and a Windows SDK that includes `fxc.exe`. Run `cargo build --release --locked` in a developer shell for `target/release/missileusb.exe`. See [GPUI for Windows](https://gpui.rs/docs/platforms/windows/).
- **Linux** · Use a working graphics driver and a Wayland or X11 session. Run `cargo build --release --locked` for `target/release/missileusb`. See [GPUI for Linux](https://gpui.rs/docs/platforms/linux/) for distro-specific packages.

The optional GitHub Actions workflow in `.github/workflows/desktop.yml` runs only when manually started. When this project is at the repository root, **Actions → Build desktop apps → Run workflow** tests and builds each artifact on its native OS. No release is published.

## Code layout

- `src/usb/discovery.rs` runs discovery and reconnection on a worker thread. Each connection gets its own command channel so earlier input cannot carry over to a new session.
- `src/usb/device.rs` encodes output reports, decodes incoming status and tracks the active operation. The worker requests a stop after 10 seconds if an operation has not finished. It also attempts to stop active operations on shutdown or an I/O failure.
- `src/usb.rs` defines the requests and events exchanged with GPUI.
- `src/content_view.rs` handles mouse and keyboard input, connection status, themes and press animations.
- `src/main.rs` configures the GPUI application, shortcuts and window.
- `icons/` contains SVGs embedded at compile time. `macos/AppIcon.icns` packages the original [Mac app icon](https://github.com/davidfekke/missileUSB/tree/main/MissileUSB/Assets.xcassets/AppIcon.appiconset) from David Fekke’s project.
