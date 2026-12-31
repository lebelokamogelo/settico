# Release checks

## Build and verify

Use a Linux checkout with Rust, rustfmt, Clippy, dbus-daemon, desktop-file-utils,
GNU tar and coreutils installed. Run these commands as your normal user.

```sh
make check
cargo test --locked joining_waits_for_the_outcome_and_leaves_no_broken_profile -- --ignored
make package
(cd target && sha256sum -c settico-*-linux-*.tar.gz.sha256)
```

The Wi-Fi test creates its own D-Bus session and simulated NetworkManager.
It covers successful activation, rejected credentials, failure to acquire an
address, hotspot startup and cleanup of failed profiles. Other tests use recorded package
operations, temporary files and simulated dialogs.

The package step builds an optimized executable, installs into a temporary
directory, validates the launcher and icon, checks each bundled theme and
verifies that uninstall removes all staged files. It writes a versioned Linux
archive and checksum under `target/`. The archive contains a `usr/` tree,
the README and the licence. Build on the target distribution if its system
libraries differ. CI runs these checks on pushes and pull requests.

## Upgrade and rollback

Use the same prefix as the existing installation. Keep the old release
archive or checkout until you have verified the upgrade. Allow any package
operations to finish and close Settico.

```sh
make build
make install PREFIX="$HOME/.local"
"$HOME/.local/bin/settico" --version
"$HOME/.local/bin/settico" --list
```

A reinstall replaces the executable, desktop entry and icon. Preferences,
themes and settings written to other programs stay in place. To roll back,
build the previous checkout and repeat the installation. To remove the
application, run `make uninstall PREFIX="$HOME/.local"` from the checkout.
See [Configuration](CONFIGURATION.md) to review saved changes separately.

## Hardware checks before broader release

Run these on disposable profiles or test machines. Record the distribution,
desktop version, hardware and any failed step. Avoid interrupting a running
package transaction. Automated checks cannot establish these results.

| Area | What to verify |
| --- | --- |
| Navigation | Compare wide, half and narrow windows. Open a card by name, go back and forward with Alt+Left and Alt+Right, and find the same setting with Ctrl+K. |
| Wi-Fi, hotspot and VPN | Reject a test password, reconnect, cancel a VPN prompt and stop a test hotspot. Confirm prior connections still work and no failed profiles remain. |
| Bluetooth | Reject a pairing request, retry with a test peripheral and disconnect. Confirm the panel recovers when the adapter is unavailable. |
| Authorisation | Cancel a polkit request. Check the error, actual system state and ability to try again. |
| Packages | Cancel during review, test a download failure in a VM and confirm that closing the window during installation waits for completion. |
| Displays | Test mixed scaling, unplugging a second monitor and the unconfirmed mode timeout. Verify overnight night light transitions and a hand-edited profile. |
| Power and graphics | Test charge limits and suspend on supported devices, missing battery controls on a desktop, and Intel, AMD and NVIDIA graphics. |
| Recovery | Confirm an undo restores the previous setting. Test a failed reload on a throwaway config and confirm that a concurrent external edit survives. |

Hyprland settings that require Lua cannot be saved on legacy configurations.
Screen reader support remains limited by the UI toolkit.
