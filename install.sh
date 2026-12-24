#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
#
# Installs `propel` (and its `ppl` alias), then the Propel modules named as arguments:
#
#   curl -fsSL https://raw.githubusercontent.com/propelmc/propel/main/install.sh | sh -s -- dev     # Propel Dev
#   curl -fsSL https://raw.githubusercontent.com/propelmc/propel/main/install.sh | sh -s -- box     # Propel Box (`propel run`)
#
# 1. Picks this machine's build (Linux x86_64/aarch64, static; macOS 15 or later on Apple silicon).
# 2. Downloads it and the release's SHA256SUMS, and checks the binary against it. With
#    `minisign` installed, SHA256SUMS's signature is checked against Propel's release key too.
# 3. Puts it in <root>/bin (<root>: $PROPEL_HOME, else ~/.propel), `ppl` a link to it.
# 4. Adds <root>/bin to PATH for new shells, scripts and agents included: shell profiles, and
#    links in ~/.local/bin when you have one (`add_to_path`; in a GitHub Actions job, $GITHUB_PATH).
# 5. Runs `propel install <modules>`.
#
# Running it again updates `propel` and installs the modules named, alongside the ones there.
#
# Environment:
#   PROPEL_HOME             where Propel lives (default ~/.propel); `propel` finds it again
#                           from where it is installed, so new shells needn't set it
#   PROPEL_VERSION          a `propel` release to install (e.g. 0.1.0; default the latest)
#   PROPEL_NO_MODIFY_PATH   1: leave shell profiles and ~/.local/bin alone
#   PROPEL_INSTALL_BASE     the release server (default https://github.com; for tests)
#   PROPEL_INSTALL_PUBKEY   the minisign key SHA256SUMS is checked with (for tests)
set -eu

repo=propelmc/propel
base=${PROPEL_INSTALL_BASE:-https://github.com}
# Propel's release key (.github/minisign.pub; a test keeps the two equal).
pubkey=${PROPEL_INSTALL_PUBKEY:-RWT1Uznh1jR5gcQ29DPmp8sloKb5vH1SIYJGImrHURvnh+ochnm10cdg}

# The look of `propel`'s own lines (src/ui.rs): colors on a terminal with NO_COLOR unset or empty.
if [ -t 2 ] && [ -z "${NO_COLOR:-}" ]; then
  red=$(printf '\033[31m') green=$(printf '\033[32m') cyan=$(printf '\033[36m')
  bold=$(printf '\033[1m') dim=$(printf '\033[2m') white=$(printf '\033[97m') reset=$(printf '\033[0m')
else
  red='' green='' cyan='' bold='' dim='' white='' reset=''
fi
say() { printf '  %s\n' "$*" >&2; }
ok() { printf '  %s✓%s  %s\n' "$green" "$reset" "$*" >&2; }
# `info LABEL VALUE`: `  ➜  LABEL  VALUE`, the arrow dim and the label bold bright white.
info() { printf '  %s➜%s  %s%s%s  %s\n' "$dim" "$reset" "$bold$white" "$1" "$reset" "$2" >&2; }
die() {
  printf '\n  %s✗%s  %s\n' "$red" "$reset" "$*" >&2
  [ -z "${tmp:-}" ] || rm -rf "$tmp"
  exit 1
}

# The release build for this machine.
target() {
  os=$(uname -s)
  arch=$(uname -m)
  case $arch in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) die "Propel doesn't support $arch processors" ;;
  esac
  case $os in
    Linux) echo "$arch-unknown-linux-musl" ;;
    Darwin)
      # A shell running under Rosetta reports x86_64 on Apple silicon; the arm64 build runs natively.
      if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2> /dev/null)" = 1 ]; then
        arch=aarch64
      fi
      [ "$arch" = aarch64 ] || die "Propel needs a Mac with Apple silicon"
      # The runtime's setup would refuse it, too, but only after the downloads.
      macos=$(sysctl -n kern.osproductversion 2> /dev/null) || macos=''
      case ${macos%%.*} in
        '' | *[!0-9]*) ;; # it can't be told
        *) [ "${macos%%.*}" -ge 15 ] || die "Propel needs macOS 15 or later, and this Mac has $macos" ;;
      esac
      echo aarch64-apple-darwin
      ;;
    MINGW* | MSYS* | CYGWIN*) die "on Windows, install Propel from PowerShell: irm https://raw.githubusercontent.com/propelmc/propel/main/install.ps1 | iex" ;;
    *) die "Propel doesn't support $os" ;;
  esac
}

# Plain HTTP only for a test server on this machine.
case $base in
  http://127.0.0.1:* | http://localhost:*) proto='=http,https' ;;
  https://*) proto='=https' ;;
  *) proto='=https' ;;
esac

# `fetch URL FILE`: downloads URL (following redirects) into FILE.
fetch() {
  if command -v curl > /dev/null 2>&1; then
    curl -fsSL --proto "$proto" --proto-redir "$proto" --retry 3 -o "$2" "$1"
  elif command -v wget > /dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    die "downloading needs curl or wget"
  fi
}

# `sha256 FILE`: FILE's SHA-256, in lower-case hex.
sha256() {
  if command -v sha256sum > /dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum > /dev/null 2>&1; then
    shasum -a 256 "$1" | cut -d' ' -f1
  elif command -v openssl > /dev/null 2>&1; then
    openssl dgst -sha256 "$1" | sed 's/.*= *//'
  else
    die "checking the download needs sha256sum, shasum or openssl"
  fi
}

# `tilde FILE`: FILE with $HOME written as ~, for messages.
tilde() {
  # shellcheck disable=SC2088 # a ~ for people to read, not to expand
  case $1 in
    "$HOME"/*) printf '~/%s' "${1#"$HOME"/}" ;;
    *) printf '%s' "$1" ;;
  esac
}

# `add_line FILE LINE [OLD]`: appends `# Propel` and LINE to FILE (made if missing) unless it has
# LINE, or OLD (what an earlier installer wrote), as a line of its own; adds FILE to the caller's
# $added. A file that can't be written (a read-only dotfiles link) is said, not fatal.
add_line() {
  if [ -f "$1" ] && { grep -qxF "$2" "$1" || { [ -n "${3:-}" ] && grep -qxF "$3" "$1"; }; }; then
    return 0
  fi
  if ! { mkdir -p "$(dirname "$1")" && printf '\n# Propel\n%s\n' "$2" >> "$1"; } 2> /dev/null; then
    say "Couldn't write $(tilde "$1"); add this line to it yourself: $2"
    return 0
  fi
  added="$added${added:+, }$(tilde "$1")"
}

# `add_to_path DIR`: makes DIR part of PATH for new shells, interactive or not: scripts and coding
# agents run `zsh -c`, `bash -lc` or no shell at all (in a GitHub Actions job, $GITHUB_PATH
# instead). Which files get which line, and why, is src/profiles.rs's doc: `propel doctor` checks
# what a new shell finds, `propel uninstall --all` takes these out. Each is added once;
# PROPEL_NO_MODIFY_PATH=1 leaves profiles and ~/.local/bin alone.
add_to_path() {
  if [ -n "${GITHUB_PATH:-}" ]; then
    echo "$1" >> "$GITHUB_PATH"
    return 0
  fi
  [ "${PROPEL_NO_MODIFY_PATH:-0}" != 1 ] && [ -n "${HOME:-}" ] || return 0
  link_local "$1"
  case $1 in
    *[\"\$\`\\]*)
      say "Add $1 to PATH yourself: a shell profile can't hold its \", \$, \` or \\"
      return 0
      ;;
  esac
  added=''
  line="case \":\$PATH:\" in *\":$1:\"*) ;; *) export PATH=\"$1:\$PATH\" ;; esac"
  old="export PATH=\"$1:\$PATH\""
  add_line "$HOME/.profile" "$line" "$old"
  if [ -f "$HOME/.bash_profile" ]; then
    add_line "$HOME/.bash_profile" "$line" "$old"
  elif [ -f "$HOME/.bash_login" ]; then
    add_line "$HOME/.bash_login" "$line" "$old"
  fi
  case ${SHELL:-} in
    */zsh)
      add_line "$HOME/.zshenv" "$line" "$old"
      if [ -n "${ZDOTDIR:-}" ] && [ "$ZDOTDIR" != "$HOME" ]; then
        add_line "$ZDOTDIR/.zshenv" "$line" "$old"
      fi
      add_line "${ZDOTDIR:-$HOME}/.zshrc" "$line" "$old"
      ;;
    */bash) add_line "$HOME/.bashrc" "$line" "$old" ;;
    */fish)
      # Global, not fish_add_path's default universal variable, which would outlive the file.
      case ${XDG_CONFIG_HOME:-} in
        /*) fish="$XDG_CONFIG_HOME/fish/conf.d/propel.fish" ;;
        *) fish="$HOME/.config/fish/conf.d/propel.fish" ;;
      esac
      fline="fish_add_path -g \"$1\""
      if ! { [ -f "$fish" ] && grep -qxF "$fline" "$fish"; }; then
        # The file is Propel's own: an earlier installer's unscoped line is replaced.
        rm -f "$fish" 2> /dev/null || true
        add_line "$fish" "$fline"
      fi
      ;;
  esac
  [ -z "$added" ] || say "Added $1 to PATH in $added (open a new terminal to use it)"
}

# `link_local DIR`: links propel and ppl into ~/.local/bin, to DIR's, when that directory exists
# or is on PATH; a file of another's there stays, as does a link elsewhere (another Propel home's
# too: remove it to have this one's), and a link that can't be made is said.
link_local() {
  dir="$HOME/.local/bin"
  [ "$1" != "$dir" ] || return 0
  case ":${PATH:-}:" in
    *":$dir:"*) mkdir -p "$dir" 2> /dev/null || return 0 ;;
    *) [ -d "$dir" ] || return 0 ;;
  esac
  linked=''
  for n in propel ppl; do
    if [ -L "$dir/$n" ] && [ "$(readlink "$dir/$n")" = "$1/$n" ]; then
      continue
    elif [ -L "$dir/$n" ]; then
      say "Left $(tilde "$dir/$n") alone: it leads to $(readlink "$dir/$n")"
    elif [ -e "$dir/$n" ]; then
      say "Left $(tilde "$dir/$n") alone: it isn't Propel's"
    elif ln -s "$1/$n" "$dir/$n" 2> /dev/null; then
      linked="$linked${linked:+ and }$n"
    else
      say "Couldn't link $n into $(tilde "$dir")"
    fi
  done
  [ -z "$linked" ] || say "Linked $linked into $(tilde "$dir")"
}

main() {
  for m in "$@"; do
    case $m in
      -*) die "unknown option $m (usage: install.sh [module...])" ;;
    esac
  done
  [ -n "${HOME:-}" ] || [ -n "${PROPEL_HOME:-}" ] || die "set HOME or PROPEL_HOME"
  root=${PROPEL_HOME:-$HOME/.propel}
  case $root in
    /*) ;;
    *) root="$(pwd)/$root" ;;
  esac
  # As propel spells it (src/paths.rs): no trailing slash.
  while [ "$root" != / ] && [ "${root%/}" != "$root" ]; do root=${root%/}; done
  bin="$root/bin"
  t=$(target)
  if [ -n "${PROPEL_VERSION:-}" ]; then
    url="$base/$repo/releases/download/v${PROPEL_VERSION#v}"
  else
    url="$base/$repo/releases/latest/download"
  fi

  printf '\n  %s✈%s  %sPropel%s %sinstaller%s\n\n' "$cyan" "$reset" "$bold$cyan" "$reset" "$dim" "$reset" >&2
  tmp=$(mktemp -d "${TMPDIR:-/tmp}/propel-install.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  trap 'rm -rf "$tmp"; exit 130' INT TERM
  say "Downloading propel for ${t}…"
  fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS" || die "couldn't download $url/SHA256SUMS"
  if command -v minisign > /dev/null 2>&1; then
    fetch "$url/SHA256SUMS.minisig" "$tmp/SHA256SUMS.minisig" || die "couldn't download SHA256SUMS.minisig"
    minisign -Vq -P "$pubkey" -m "$tmp/SHA256SUMS" > /dev/null 2>&1 \
      || die "SHA256SUMS's signature doesn't verify with Propel's release key"
  fi
  file="propel-$t"
  want=$(awk -v f="$file" '$2 == f || $2 == "*" f { print $1; exit }' "$tmp/SHA256SUMS")
  [ -n "$want" ] || die "this release has no build for $t"
  fetch "$url/$file" "$tmp/$file" || die "couldn't download $url/$file"
  got=$(sha256 "$tmp/$file")
  [ "$got" = "$want" ] || die "the download is corrupt (SHA-256 $got, expected $want)"

  mkdir -p "$bin"
  chmod 755 "$tmp/$file"
  mv -f "$tmp/$file" "$bin/.propel.new"
  mv -f "$bin/.propel.new" "$bin/propel"
  ln -sf propel "$bin/ppl"
  ok "propel $("$bin/propel" --version | sed 's/^propel //') in $bin"
  add_to_path "$bin"

  rm -rf "$tmp"
  trap - EXIT INT TERM
  if [ "$#" -gt 0 ]; then
    # `curl … | sh` gives this script the pipe as stdin: questions go to the terminal.
    if [ -r /dev/tty ] && (: < /dev/tty) 2> /dev/null; then
      exec "$bin/propel" install "$@" < /dev/tty
    fi
    exec "$bin/propel" install "$@"
  fi
  printf '\n' >&2
  info Next 'propel install dev'
  printf '\n' >&2
}

main "$@"
