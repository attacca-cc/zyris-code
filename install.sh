#!/bin/sh
# Install zyris-code on macOS or Linux.
#
#   curl -fsSL https://github.com/attacca-cc/zyris-code/releases/latest/download/install.sh | sh
#
# Options (after `| sh -s --`):
#   --version <tag>     install that release instead of the newest
#   --dir <path>        install there instead of ~/.local/bin
#   --no-modify-path    do not touch any shell startup file
#
# **Nothing here needs root.** It installs under your home directory, so a machine you only have
# an account on is enough.
set -eu

REPO="attacca-cc/zyris-code"
BIN="zyris-code"
# **`zyris` is not ours.** This installer used to drop a `zyris` symlink beside the binary as a
# short name. On Linux the command that installs a Zyris node *is* `zyris`, so squatting it here
# means whichever of the two was installed second silently wins — and the loser is a command
# somebody has already learned. The name is left alone; a symlink an earlier version of this
# script created is removed below.
STALE_ALIAS="zyris"

VERSION=""
INSTALL_DIR="${ZYRIS_CODE_INSTALL_DIR:-$HOME/.local/bin}"
MODIFY_PATH=1

# ── How it looks ─────────────────────────────────────────────────────────────
#
# **One account in marked rows**, the same marks and colours the app uses for the lines it prints
# around an update, so the two read as one thing rather than two programs talking over each other.
#
# Colour only for a terminal, never under NO_COLOR or TERM=dumb: piped into a log, the escapes are
# noise. **Marks only where the locale says UTF-8** — a bare container with no LANG draws `✓` as
# mojibake, and ASCII marks say the same thing.
paints() { [ -t "$1" ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-}" != dumb ]; }
esc="$(printf '\033')"
if paints 1; then
  bold="$esc[1m" dim="$esc[2m" reset="$esc[0m"
  cyan="$esc[1;36m" green="$esc[1;32m" yellow="$esc[1;33m"
else
  bold="" dim="" reset="" cyan="" green="" yellow=""
fi
if paints 2; then red="$esc[1;31m" err_reset="$esc[0m"; else red="" err_reset=""; fi
case "${LC_ALL:-${LC_CTYPE:-${LANG:-}}}" in
  *UTF-8*|*utf-8*|*UTF8*|*utf8*) m_busy="↓" m_ok="✓" m_warn="!" m_err="✗" sep="·" ;;
  *) m_busy=">" m_ok="+" m_warn="!" m_err="x" sep="-" ;;
esac

say() { printf '%s\n' "$*"; }
# row <colour> <mark> <label> <detail>
row() { printf '  %s%s%s %s%-10s%s %s\n' "$1" "$2" "$reset" "$bold" "$3" "$reset" "$4"; }
busy() { row "$cyan" "$m_busy" "$1" "$2"; }
ok() { row "$green" "$m_ok" "$1" "$2"; }
note() { row "$yellow" "$m_warn" "$1" "$2"; }
# A line under a row: an explanation dim, a command to type bold.
hint() { printf '    %s%s%s\n' "$dim" "$*" "$reset"; }
cmd() { printf '      %s%s%s\n' "$bold" "$*" "$reset"; }
die() { printf '  %s%s %-10s%s %s\n' "$red" "$m_err" error "$err_reset" "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:?--version needs a tag}"; shift 2 ;;
    --dir) INSTALL_DIR="${2:?--dir needs a path}"; shift 2 ;;
    --no-modify-path) MODIFY_PATH=0; shift ;;
    -h|--help)
      say "install zyris-code"
      say "  --version <tag>     install that release instead of the newest"
      say "  --dir <path>        install there instead of ~/.local/bin"
      say "  --no-modify-path    do not touch any shell startup file"
      exit 0 ;;
    *) die "unknown option: $1" ;;
  esac
done

# ── Which build ──────────────────────────────────────────────────────────────
os="$(uname -s)"
arch="$(uname -m)"
case "$os" in
  Linux) os_part="unknown-linux-gnu" ;;
  Darwin) os_part="apple-darwin" ;;
  *) die "unsupported system: $os. Build from source: cargo install --git https://github.com/$REPO zyris-code" ;;
esac
case "$arch" in
  x86_64|amd64) arch_part="x86_64" ;;
  arm64|aarch64) arch_part="aarch64" ;;
  *) die "unsupported architecture: $arch" ;;
esac
target="${arch_part}-${os_part}"
archive="${BIN}-${target}.tar.gz"

if [ -n "$VERSION" ]; then
  base="https://github.com/$REPO/releases/download/$VERSION"
else
  base="https://github.com/$REPO/releases/latest/download"
fi

# ── Fetch ────────────────────────────────────────────────────────────────────
#
# Two ways of fetching, on purpose. `fetch` is silent and `show` draws a progress bar, and only the
# archive gets the bar: it is the one download here big enough for the wait to need explaining, and
# a bar for a one-line checksum file is noise.
#
# **The bar is drawn here, not by curl or wget.** Theirs runs the width of the terminal with no
# ends to it, and each tool draws a different one; this one is the same fixed `[####....]` the
# Windows installer draws. The download runs in the background and the bar reads how much of the
# file has arrived against the size the server announced.
#
# **Only for somebody watching**, and only when the size is known. Written to something that is not
# a terminal, `\r` returns nowhere and every redraw is another line. `[ -t 1 ]` asks about stdout,
# where the rows go too — and it survives `curl … | sh`, which puts the pipe on stdin.
if command -v curl >/dev/null 2>&1; then
  fetch() { ${replace:-} curl -fsSL "$1" -o "$2"; }
  headers() { curl -fsSLI "$1" 2>/dev/null; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { ${replace:-} wget -qO "$2" "$1"; }
  headers() { wget -q -S --spider "$1" 2>&1; }
else
  die "neither curl nor wget is available"
fi

# The size the server announces, after redirects; 0 when it says nothing usable.
size_of() {
  n="$(headers "$1" | tr -d '\r' | awk 'tolower($1) == "content-length:" { n = $2 } END { print n }')"
  case "$n" in '' | *[!0-9]*) echo 0 ;; *) echo "$n" ;; esac
}

# draw <bytes so far> <total>: `[####........]  42%   3.6 / 8.1 MB`, rewritten in place.
draw() {
  awk -v d="$1" -v t="$2" -v c="$cyan" -v g="$dim" -v r="$reset" 'BEGIN {
    w = 28; p = int(d * 100 / t); if (p > 100) p = 100
    f = int(p * w / 100); full = ""; rest = ""
    for (i = 0; i < f; i++) full = full "#"
    for (i = f; i < w; i++) rest = rest "."
    printf "\r    [%s%s%s%s%s%s] %3d%%  %5.1f / %.1f MB", c, full, r, g, rest, r, p, d / 1048576, t / 1048576
  }'
}

show() {
  total=0
  [ -t 1 ] && total="$(size_of "$1")"
  [ "$total" -gt 0 ] || { fetch "$1" "$2"; return; }
  # **`exec`, so the process id is the download's.** A function sent to the background runs in a
  # subshell with the download as its child, and stopping the subshell left the download running.
  (replace=exec; fetch "$1" "$2") &
  pid=$!
  while kill -0 "$pid" 2>/dev/null; do
    got=0
    [ -f "$2" ] && got="$(wc -c < "$2")"
    draw "$got" "$total"
    # A fraction of a second where `sleep` takes one, which is everywhere this runs but strict POSIX.
    sleep 0.2 2>/dev/null || sleep 1
  done
  # Forgotten once reaped, so the trap never signals a process id that has been handed on.
  if wait "$pid"; then
    pid=""
    draw "$total" "$total"
    printf '\n'
  else
    pid=""
    printf '\n'
    return 1
  fi
}

tmp="$(mktemp -d)"
# However this ends, do not leave a directory behind.
# A download left running in the background is stopped with it.
#
# **Nothing in here may fail.** Under `set -e` a failing command in the trap ends the script with
# its status, skipping the rest of the trap. A `kill` with no download running (the usual case)
# turned every successful install into exit 1, which an update reports as "could not update", and
# left the temporary directory behind.
#
# **A signal ends the script; the exit trap cleans up.** Trapped on INT itself, the cleanup ran and
# the script carried on past an interrupted download. A background download ignores Ctrl+C in a
# non-interactive shell, so it is stopped here rather than left to finish on its own.
pid=""
cleanup() { [ -z "$pid" ] || kill "$pid" 2>/dev/null || :; rm -rf "$tmp"; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

say ""
printf '  %s%szyris-code%s %sinstaller%s\n' "$bold" "$cyan" "$reset" "$bold" "$reset"
hint "${VERSION:-latest} $sep $target $sep $INSTALL_DIR"
say ""

busy "download" "$archive"
show "$base/$archive" "$tmp/$archive" \
  || die "no build for $target in that release. See https://github.com/$REPO/releases"

# **Check the download before unpacking it.** This is a binary about to go on your PATH.
if fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" 2>/dev/null; then
  if command -v sha256sum >/dev/null 2>&1; then
    sum="$(sha256sum "$tmp/$archive" | cut -d' ' -f1)"
  elif command -v shasum >/dev/null 2>&1; then
    sum="$(shasum -a 256 "$tmp/$archive" | cut -d' ' -f1)"
  else
    sum=""
    note "skipped" "checksum: no sha256 tool found"
  fi
  if [ -n "$sum" ]; then
    want="$(grep " $archive\$" "$tmp/SHA256SUMS" | cut -d' ' -f1 || true)"
    [ -n "$want" ] || die "$archive is not listed in SHA256SUMS"
    [ "$sum" = "$want" ] || die "checksum mismatch for $archive — refusing to install"
    ok "verified" "sha256 checksum"
  fi
else
  note "skipped" "checksum: SHA256SUMS is missing from this release"
fi

# ── Install ──────────────────────────────────────────────────────────────────
tar -xzf "$tmp/$archive" -C "$tmp"
[ -f "$tmp/$BIN" ] || die "the archive did not contain $BIN"

mkdir -p "$INSTALL_DIR"
# Write beside the target and rename, so a half-written file never sits on PATH — and so
# replacing a copy that is currently running does not fail.
install_tmp="$INSTALL_DIR/.$BIN.new.$$"
cp "$tmp/$BIN" "$install_tmp"
chmod 755 "$install_tmp"
mv -f "$install_tmp" "$INSTALL_DIR/$BIN"

# Take back the `zyris` name if an earlier version of this script left it here.
#
# **Only a symlink pointing at our own binary.** That is the shape this script made, so it is the
# one we can be sure we own. Where `ln -s` failed the old fallback wrote a *copy*, which is
# indistinguishable from a file somebody put there on purpose — that one is reported rather than
# deleted, because guessing wrong deletes a stranger's program.
stale="$INSTALL_DIR/$STALE_ALIAS"
if [ -L "$stale" ] && [ "$(readlink "$stale")" = "$BIN" ]; then
  rm -f "$stale"
  ok "removed" "the old $STALE_ALIAS link; the command is $BIN"
elif [ -e "$stale" ] && [ ! -L "$stale" ] && cmp -s "$stale" "$INSTALL_DIR/$BIN"; then
  note "note" "$stale is a copy of $BIN left by an older installer"
  hint "remove it if you want the $STALE_ALIAS name free for a Zyris node"
fi

# **Do not run it to ask its version.** It is a TUI that starts on launch and takes no
# arguments, so that would open the app in the middle of an install.
ok "installed" "$INSTALL_DIR/$BIN"

# ── shell integration ────────────────────────────────────────────────────────
# Up to two lines get written, **each with its own marker**, so a later version adds whatever an
# earlier one did not: the PATH export, and — zsh only — an alias that stops the shell from eating
# a prompt before this program ever starts.
#
# **zsh refuses to run a command carrying a glob that matched nothing.** `zyris-code -p 이거 뭐야?`
# dies as `no matches found: 뭐야?` and the binary is never started, so nothing inside it can
# help — the fix has to live in the shell. `noglob` turns matching off for this one command.
# bash needs none of it (an unmatched pattern is passed through as text), and fish has no
# equivalent, so there quoting stays the only way.
# The PATH marker keeps its old wording: installs made by earlier versions carry it, and changing
# it would make this add a second copy of a line that is already there.
path_mark="# added by zyris-code installer"
glob_mark="# zyris-code installer: keeps ? and * in a prompt"

# A marker per line written, so a second run finds its own work instead of appending again.
# **The markers must not be prefixes of one another** — `grep -F` would then find the wrong one
# and decide the work was already done.
add_to() {
  file="$1"
  mark="$2"
  text="$3"
  [ -e "$file" ] || : > "$file"
  if grep -Fq "$mark" "$file" 2>/dev/null; then
    return 1
  fi
  printf '\n%s\n%s\n' "$mark" "$text" >> "$file"
  return 0
}

# Already reachable? Then the PATH line is not wanted — writing it anyway is how startup files
# collect the same line four times. **The alias may still be missing**, so this no longer leaves.
case ":${PATH}:" in
  *":$INSTALL_DIR:"*) on_path=1 ;;
  *) on_path=0 ;;
esac

if [ "$MODIFY_PATH" = 0 ]; then
  # **An update passes this**, and an update has no business rewriting startup files — nor
  # telling somebody already running it how to start it.
  if [ "$on_path" = 0 ]; then
    note "not found" "$INSTALL_DIR is not on your PATH. Add it yourself:"
    cmd "export PATH=\"$INSTALL_DIR:\$PATH\""
  fi
  exit 0
fi

shell_name="$(basename "${SHELL:-sh}")"
path_line="export PATH=\"$INSTALL_DIR:\$PATH\""
# One name now. An install made by an earlier version carries both, and that line is left as it
# is: `add_to` skips a file that already has the marker, and `noglob zyris` does no harm to a
# `zyris` that turns out to be a node.
glob_line="alias $BIN='noglob $BIN'"

edited=""
aliased=""
case "$shell_name" in
  bash)
    # macOS terminals start a login shell, which reads .bash_profile and not .bashrc; Linux
    # terminals do the opposite. Writing to whichever exists covers both without guessing.
    if [ "$on_path" = 0 ]; then
      for f in "$HOME/.bashrc" "$HOME/.bash_profile"; do
        [ -e "$f" ] || [ "$f" = "$HOME/.bashrc" ] || continue
        if add_to "$f" "$path_mark" "$path_line"; then edited="$edited $f"; fi
      done
    fi
    ;;
  zsh)
    rc="${ZDOTDIR:-$HOME}/.zshrc"
    if [ "$on_path" = 0 ] && add_to "$rc" "$path_mark" "$path_line"; then edited="$edited $rc"; fi
    if add_to "$rc" "$glob_mark" "$glob_line"; then aliased="$rc"; fi
    ;;
  fish)
    # fish has no `export`, and conf.d is the place meant for exactly this.
    if [ "$on_path" = 0 ]; then
      conf="${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/zyris-code.fish"
      mkdir -p "$(dirname "$conf")"
      if add_to "$conf" "$path_mark" "fish_add_path \"$INSTALL_DIR\""; then edited="$edited $conf"; fi
    fi
    ;;
  *)
    if [ "$on_path" = 0 ] && add_to "$HOME/.profile" "$path_mark" "$path_line"; then
      edited="$edited $HOME/.profile"
    fi
    ;;
esac

if [ -n "$edited" ]; then
  ok "PATH" "added $INSTALL_DIR in:$edited"
  hint "open a new terminal, or run this once in this one:"
  cmd "export PATH=\"$INSTALL_DIR:\$PATH\""
elif [ "$on_path" = 0 ]; then
  ok "PATH" "$INSTALL_DIR is already set up in your shell's startup file"
  hint "open a new terminal to pick it up"
fi
if [ -n "$aliased" ]; then
  ok "zsh" "taught it to leave your prompts alone, in $aliased"
  hint "so this works unquoted:"
  cmd "$BIN -p what is broken here?"
fi
say ""
printf '  %sRun it with%s  %s%s%s\n' "$dim" "$reset" "$bold" "$BIN" "$reset"
say ""
