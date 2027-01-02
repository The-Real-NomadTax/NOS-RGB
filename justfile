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
    cargo test -- --ignored --nocapture --test-threads=1 --skip live_board --skip live_headers --skip live_compare --skip live_worker --skip live_headset

# Test the real motherboard fans; needs `just motherboard-fans`, so quit the app first
test-motherboard-fans:
    cargo test live_board -- --ignored --nocapture

# Test the motherboard's RGB headers; needs `just motherboard-lights`, so quit the app first
test-motherboard-lights:
    cargo test live_headers -- --ignored --nocapture

# Test the headset's lights; needs `just headset-lights`, so quit the app first
test-headset:
    cargo test live_headset -- --ignored --nocapture

# Send the same light round every fan, to compare the motherboard's with NZXT's by eye; quit the app first
test-compare-fans:
    cargo test live_compare_fans -- --ignored --nocapture

# Check that the cooler keeps answering while its lights, screen and speeds are all in use; quit the app first
test-app:
    cargo test live_worker_built_in -- --ignored --nocapture
    cargo test live_worker_temperatures -- --ignored --nocapture

# Play effects on every light by eye; quit the app first
test-lights:
    cargo test live_lights -- --ignored --nocapture

# Render a page to a PNG without a window: cooling, lighting, effects, effect-settings, header or display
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

# Allow control of an Alienware AW520H headset's lights; asks for your password
headset-lights:
    ./headset-lights.sh

# Undo `headset-lights`; asks for your password
remove-headset-lights:
    ./headset-lights.sh --remove

# Undo `motherboard-fans`; asks for your password
remove-motherboard-fans:
    ./motherboard-fans.sh --remove

# Delete build output
clean:
    cargo clean
