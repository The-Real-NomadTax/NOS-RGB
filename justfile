# List the recipes
default:
    @just --list

# Run the app from source
run *args:
    cargo run --release -- {{args}}

# Print temperatures and fan speeds
status: (run "status")

# Build the release binary
build:
    cargo build --release

# Run the tests; touches no hardware
test:
    cargo test

# Lint
lint:
    cargo clippy --all-targets

# Test the real cooler, LCD and lights; changes speeds and colors, so quit the app first
test-hardware:
    cargo test -- --ignored --nocapture --test-threads=1 --skip live_board --skip live_headers

# Test the real motherboard fans; needs `just motherboard-fans`, so quit the app first
test-motherboard-fans:
    cargo test live_board -- --ignored --nocapture

# Test the motherboard's RGB headers; needs `just motherboard-lights`, so quit the app first
test-motherboard-lights:
    cargo test live_headers -- --ignored --nocapture

# Render a page to a PNG without a window: cooling, lighting, effects or display
snap scene="cooling" out="target/snap.png":
    cargo run -- --snap {{quote(out)}} --scene {{quote(scene)}}

# Build and add to the app menu
install:
    ./install.sh

# Remove the app; keeps your settings
uninstall:
    rm -f ~/.local/bin/nos-rgb "${XDG_DATA_HOME:-$HOME/.local/share}/applications/local.nos_rgb.desktop"

# Install the driver for fans plugged into the motherboard; asks for your password
motherboard-fans:
    ./motherboard-fans.sh

# Allow control of the motherboard's RGB headers; asks for your password
motherboard-lights:
    ./motherboard-lights.sh

# Undo `motherboard-lights`; asks for your password
remove-motherboard-lights:
    ./motherboard-lights.sh --remove

# Undo `motherboard-fans`; asks for your password
remove-motherboard-fans:
    ./motherboard-fans.sh --remove

# Delete build output
clean:
    cargo clean
