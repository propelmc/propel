#!/usr/bin/env bash
# Tests scripts/check-module.sh with a small fake module: a good one passes every check, and each
# single fault fails its own check and no other.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
check=scripts/check-module.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail=0

# The module. $FAULT names what is wrong with it.
cat > "$tmp/propel-fake" << 'MODULE'
#!/bin/sh
is() { [ "${FAULT:-}" = "$1" ]; }
# The caller's runtime is never given: a module could wake it.
[ "${PROPEL_HOST:-}" = http://127.0.0.1:1 ] || { echo "PROPEL_HOST is '${PROPEL_HOST:-}'" >&2; exit 1; }
! is deaf || { trap '' TERM; while :; do sleep 1; done; }
! is quiet-variable || [ -z "${PROPEL_QUIET:-}" ] || { echo 'error: bad PROPEL_QUIET' >&2; exit 14; }
! is verbose-variable || [ -z "${PROPEL_VERBOSE:-}" ] || { echo 'error: bad PROPEL_VERBOSE' >&2; exit 1; }
json=${PROPEL_JSON:-}
! is json-variable || json=
early='' command='' help='' doctor='' value='' refused=''
refuse() { refused="$refused$1"; }
for arg; do
  [ -z "$value" ] || { value=''; continue; }
  case $arg in
    -h | --help) help=1 ;;
    --version)
      { ! is version-late || [ -z "$command" ]; } || { echo 'fake 1.0.0'; exit; }
      if is version; then echo 1.0.0; elif is version-words; then echo 'propel-fake is good'; else echo 'propel-fake 1.0.0'; fi
      exit
      ;;
    --json)
      ! is json-late || [ -z "$command" ] || refuse "$arg, "
      ! is json-early || [ -n "$command" ] || early=1
      json=1
      ;;
    -q | -v | --quiet | --verbose) ! is "no $arg" || refuse "$arg, " ;;
    --host) ! is "no $arg" || refuse "$arg, "; value=1 ;;
    --doctor) doctor=1 ;;
    help) is no-help && refuse "$arg" || help=word ;;
    start | stop) command=$arg ;;
    *) refuse "$arg" ;;
  esac
done
[ -z "$early" ] || [ -z "$command" ] || json=
if [ -n "$refused" ]; then
  ! is wrong-on-stdout || echo 'Usage: propel fake COMMAND'
  if [ -z "$json" ] || is json-text; then
    echo "error: unexpected argument $refused" >&2
    ! is colours || printf '\033[31mred\033[0m\n' >&2
    ! is words || echo "Run 'propel-engine doctor'" >&2
  else
    echo "{\"error\": {\"code\": \"invalid_argument\", \"message\": \"unexpected $refused\", \"retryable\": false}}$(! is json-twice || echo ' {}')" >&2
  fi
  ! is exit-code || exit 2
  exit 14
fi
if [ -n "$help" ]; then
  if is no-commands; then echo 'Subcommands:'; else echo 'Commands:'; fi
  if is help-line; then echo '  start NAME  Start a server'; else echo '  start  Start a server'; fi
  printf '  stop   Stop it\n\nOptions:\n  -q, --quiet  Less\n'
  [ -z "$command" ] || { is help-general && [ "$help" = word ]; } || echo "  --name NAME  What to $command"
  ! is short-option || [ -z "$command" ] || echo '  -n, --name NAME  Its name'
  exit
fi
if [ -n "$doctor" ]; then
  ! is doctor-slow || sleep 12
  id=fake.runtime status=fail
  ! is doctor-id || id=runtime
  ! is doctor-status || status=bad
  echo "{\"checks\": [{\"id\": \"$id\", \"title\": \"Runtime\", \"status\": \"$status\", \"summary\": \"not there\"}]}"
  ! is doctor-exit-code || exit 0
  exit 1
fi
if is json-bare; then echo 'Commands: start, stop'; else echo '{"servers": []}'; fi
MODULE
chmod +x "$tmp/propel-fake"

# `expect FAULT CHECK…`: with FAULT exactly these checks fail.
expect() {
  local fault=$1 code=0 want=0 got
  shift
  [ $# = 0 ] || want=1
  FAULT=$fault PROPEL_JSON=1 PROPEL_HOST=http://runtime.test "$check" "$tmp/propel-fake" > "$tmp/out" 2>&1 || code=$?
  got=$(sed -n 's/^FAIL  //p' "$tmp/out")
  if [ "$code" != "$want" ] || [ "$got" != "$(printf '%s\n' "$@")" ]; then
    printf 'check-module: fault "%s": expected exit code %s and [%s] to fail, got %s and [%s]\n' \
      "$fault" "$want" "$*" "$code" "$got" >&2
    cat "$tmp/out" >&2
    fail=1
  fi
}

variables='PROPEL_QUIET=1, PROPEL_VERBOSE=1'
expect ''
expect version --version "--doctor --json" # without a name no id is right
expect version-words --version
expect no-commands "the help lists the subcommands"
expect help-line "the help lists the subcommands"
expect no-help help
expect help-general help
expect version-late "--version after a subcommand"
expect short-option "short options"
expect exit-code "a wrong command or option" "the same with --json" -q --quiet -v --verbose --json --host "PROPEL_JSON=1" "$variables"
expect wrong-on-stdout "a wrong command or option" "the same with --json" -q --quiet -v --verbose --json --host "PROPEL_JSON=1" "$variables"
expect json-text "the same with --json" --json "PROPEL_JSON=1"
expect json-variable "PROPEL_JSON=1"
for option in -q --quiet -v --verbose --host; do
  expect "no $option" "$option"
done
expect json-late --json
expect json-early --json
expect json-twice "the same with --json" --json "PROPEL_JSON=1"
expect quiet-variable "$variables"
expect verbose-variable "$variables"
expect json-bare "--json without a subcommand"
for fault in doctor-id doctor-status doctor-exit-code; do
  expect $fault "--doctor --json"
done
expect colours "no terminal"
expect words words

# What it says of a fault: the command, what was expected and what came.
FAULT=no-help "$check" "$tmp/propel-fake" > "$tmp/out" && fail=1
for line in '  expected: -h, --help and help print' '    propel-fake help start' '      exit code 14' \
  '      stderr: error: unexpected argument help' 'check-module: 1 of 19 checks failed for propel-fake'; do
  grep -qF -e "$line" "$tmp/out" || { echo "check-module: the output lacks \"$line\"" >&2; fail=1; }
done

# Where there is no such tool, nothing limits a program (see the script).
if command -v timeout > /dev/null || command -v gtimeout > /dev/null; then
  expect doctor-slow "--doctor --json"
  # The first command of one that ignores SIGTERM, with a second for each limit.
  sed 's/^seconds=60$/seconds=1/; s/-k 5/-k 1/; s/^verdict$/verdict; exit 3/' "$check" > "$tmp/check.sh"
  code=0
  SECONDS=0
  FAULT=deaf sh "$tmp/check.sh" "$tmp/propel-fake" > "$tmp/out" 2>&1 || code=$?
  { [ $code = 3 ] && [ $SECONDS -lt 30 ]; } || { echo "check-module: $code after $SECONDS s of a program that ignores SIGTERM" >&2; fail=1; }
fi

# What is no program at all isn't a failed check.
for args in '' "$tmp" "$tmp/missing"; do
  code=0
  "$check" ${args:+"$args"} > /dev/null 2>&1 || code=$?
  [ $code = 2 ] || { echo "check-module: \"$args\" must end with 2, not $code" >&2; fail=1; }
done

[ "$fail" = 0 ] && echo "check-module: all cases pass"
exit "$fail"
