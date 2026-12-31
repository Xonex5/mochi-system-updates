# System updates

The packages waiting for an update on Arch and CachyOS, in Mochi's control
center: how many, from where, and whether the system needs a reboot or some
packages need a rebuild. It only looks. The Update button opens a terminal
with the system's own upgrade, where you read it, answer it and type your
password.

Mochi's builtin `updater` is something else: it follows Mochi's own releases.

## What it shows

- A card with the count, split by source, a red mark when a reboot is needed
  and the number of packages to rebuild.
- A page with every package and its old and new version, grouped by source.
  The kernel, the graphics driver and Mochi are marked and come first in
  their group. Packages in pacman's `IgnorePkg` are listed at the end and not
  counted.
- A bubble when a reboot is needed, or from `bubble_from` updates on. A click
  opens the page.

## Where it looks

| Source | With | |
|---|---|---|
| Repositories | `checkupdates` | It refreshes a copy of the databases in `~/.cache/mochi/system-updates`, about 15 MB. Your system's own databases stay as they are, so a later `pacman -S` can't make a partial upgrade. |
| AUR | `paru -Qua`, or `yay -Qua` | Skipped when neither is installed. |
| Flatpak | `flatpak remote-ls --updates` | Skipped when it isn't installed. The default upgrade command doesn't update these: see `command`. |
| Rebuilds | `checkrebuild` | From `rebuild-detector`. Skipped when it isn't installed. |

It looks three minutes after Mochi starts, every `interval_hours`, and when
pacman finishes. The last result is kept in
`~/.local/state/mochi/system-updates.json`, so restarting Mochi doesn't look
again before it's time, unless packages changed in between. When a source
doesn't answer, its last result stays, the page says why, and it tries again
after 30 minutes, then an hour, up to the interval.

When pacman finishes, updated packages leave the list after ten seconds,
before the new check. Flatpak updates leave it at the next check.

## When the upgrade can't go through

pacman refuses the whole upgrade when one new package would leave an installed
one without something it needs. After each check, the plugin works the upgrade
out on its copy of the databases, without installing anything, and says so on
the page before you start it.

- When the repositories have a package with the name of what's missing, and the
  upgrade goes through with it, the Update button installs it too. For example,
  `dotnet-runtime` moved to version 11 while Pinta still needs
  `dotnet-runtime-10.0`, so the button runs `paru -Syu dotnet-runtime-10.0`.
  The page tells you what to add if you set a `command` of your own.
- Otherwise the page says which package needs what. The upgrade goes through
  once you update or remove that package.

The plugin never picks a package that `IgnorePkg` keeps back. Two packages in
conflict don't count as blocked, since pacman asks you about them in the
terminal.

## When a reboot is needed

- The running kernel's package was updated. Its modules directory in
  `/usr/lib/modules` is gone, or, with a hook that keeps it, pacman's log says
  that the package changed version since the boot. Updating another kernel,
  like `linux-cachyos-lts` while `linux-cachyos` runs, or reinstalling the same
  version, doesn't count.
- `nvidia-utils` was updated since the boot, and the driver still loaded is
  another version.

Other packages that a reboot would help, like systemd or the microcode, aren't
looked at.

## Needs

- Mochi 0.5.0 or newer. The last version for Mochi 0.4.8 is commit `0f955b1`.
- `pacman-contrib` for `checkupdates`.
- Optional: `paru` or `yay`, `flatpak`, `rebuild-detector`.
- A terminal: kitty, ghostty, alacritty, foot, or another in `$TERMINAL` or
  the `terminal` setting.

## Install

1. List the plugin in `~/.config/mochi/plugins.toml`:

   ```toml
   [plugins.system-updates]
   source = "git:github.com/Xonex5/mochi-system-updates"
   ```

2. `mochi plugins install system-updates --yes` builds it.
3. Add `"system-updates"` to `modules`. The settings panel keeps its own copy
   of `modules` in `~/.config/mochi/changes.toml`, so add it there when that
   file has one. Then run `mochi reload`.

## Settings

In `[module.system-updates]`, see `settings.toml`:

| Key | Default | |
|---|---|---|
| `interval_hours` | `6` | Hours between two checks. |
| `bubble_from` | `500` | The bubble shows from this many updates on; 0 for never. A needed reboot shows it either way. |
| `terminal` | `[]` | The terminal, like `["kitty"]`. A single name gets the arguments that terminal needs before a command; several words are used as they are. Empty takes `$TERMINAL`, or the first of kitty, ghostty, alacritty and foot. |
| `command` | `""` | What the Update button runs, in `sh`. Empty takes `paru -Syu`, `yay -Syu` or `sudo pacman -Syu`, with the packages the upgrade needs to go through. For Flatpak too, set `"paru -Syu && flatpak update"`. |

## Actions

- `mochi ipc system-updates status` prints the result.
- `mochi ipc system-updates refresh` looks now, and returns once the card and
  `status` have the result. It fails with the reason when a source didn't
  answer.
- `mochi ipc system-updates update` opens the terminal.

The terminal runs in a systemd scope of its own, so restarting or stopping
Mochi, or the plugin, doesn't end an upgrade. It stays open at the end until
you press Enter.

## Mochi updates

`Cargo.toml` builds against the SDK of Mochi 0.5.0 (`mochi-sdk`, tag `v0.5.0`
of DavidutzDev/mochi): bump the tag to the installed release, then run
`cargo update -p mochi-sdk`, since the build uses `--locked`.
