#!/bin/sh
# Checks a module against docs/module-contract.md, as far as that goes without a runtime:
#
#   scripts/check-module.sh PROGRAM
#
# PROGRAM is the module's program (propel-box, propel-dev), or `propel` itself, of which nothing is
# asked that only modules do. It runs in an empty directory with an empty Propel home, no runtime,
# no terminal and none of the caller's PROPEL_* variables, and is only given command lines that
# can't start anything.
#
# For each check that fails it prints what was expected and what came. Exit code: 0 when all pass,
# 1 when one fails, 2 when it can't check. It needs a POSIX shell and jq.
set -u

case ${1:-} in
  '' | -*)
    echo "usage: $0 PROGRAM" >&2
    exit 2
    ;;
  */*) program=$(cd "$(dirname "$1")" 2> /dev/null && pwd)/$(basename "$1") ;;
  *) program=$(command -v "$1") ;;
esac
{ [ -f "$program" ] && [ -x "$program" ]; } || {
  echo "check-module: $1 is no program" >&2
  exit 2
}
command -v jq > /dev/null || {
  echo "check-module: needs jq" >&2
  exit 2
}

tmp=$(mktemp -d) || exit 2
trap 'rm -rf "$tmp"' EXIT
trap 'exit 2' INT TERM
mkdir "$tmp/user" "$tmp/empty"
for v in $(env | sed -n 's/^\(PROPEL_[A-Za-z0-9_]*\)=.*/\1/p') NO_COLOR CLICOLOR_FORCE FORCE_COLOR; do
  unset "$v"
done
# A runtime that isn't there: never this machine's own, which a connection to its socket can start.
export HOME="$tmp/user" PROPEL_HOME="$tmp/user/propel" PROPEL_ENGINE="$tmp/no-runtime"
export PROPEL_HOST=http://127.0.0.1:1
# Where there is no such tool (macOS), a program that hangs is the CI job's to end.
limit=$(command -v timeout || command -v gtimeout || true)

name=propel
ran=''
code=0
seconds=60
# `run ARGS…`: runs the program. Its exit code is in $code, its output in $tmp/out and $tmp/err. One that
# doesn't end by itself is asked to, and five seconds later made to.
run() {
  ran="$name $*"
  (cd "$tmp/empty" && exec ${limit:+"$limit" -k 5 "$seconds"} "$program" "$@") < /dev/null > "$tmp/out" 2> "$tmp/err"
  code=$?
  cat "$tmp/out" "$tmp/err" >> "$tmp/all"
}

checks=0
failed=0
# `check WHAT EXPECTED`: begins a check. `wrong` after it says that the last run wasn't as expected.
check() {
  what=$1
  expected=$2
  runs=0
  : > "$tmp/wrong"
}
# What the first ones said is shown, of the others only the command.
wrong() {
  runs=$((runs + 1))
  {
    echo "    $ran"
    if [ $runs -le 2 ]; then
      echo "      exit code $code"
      for f in out err; do
        grep -v '^ *$' "$tmp/$f" | head -n 5 | cut -c 1-300 | sed "s/^/      std$f: /"
      done
    fi
  } >> "$tmp/wrong"
}
# Ends the check.
verdict() {
  checks=$((checks + 1))
  if [ -s "$tmp/wrong" ]; then
    failed=$((failed + 1))
    printf 'FAIL  %s\n  expected: %s\n  came:\n' "$what" "$expected"
    cat "$tmp/wrong"
  else
    printf 'ok    %s\n' "$what"
  fi
}

# Whether the last run printed text on stdout alone, and it worked.
answered() { [ "$code" = 0 ] && [ -s "$tmp/out" ] && [ ! -s "$tmp/err" ]; }

# `refused WORD`: whether the last run ended as a wrong command line does, over WORD: 14, and nothing
# on stdout. The usage that may stand below the error repeats what is right.
refused() {
  [ "$code" = 14 ] && [ ! -s "$tmp/out" ] && grep -v '^ *Usage:' "$tmp/err" | grep -qF -e "$1"
}

# `object FILE EXPR`: whether FILE is one JSON object on one line, for which the jq expression EXPR holds.
object() {
  [ "$(wc -l < "$1")" -eq 1 ] \
    && jq -es "length == 1 and (.[0] | type == \"object\" and ($2))" "$1" > /dev/null 2>&1
}

# Whether the last run ended with one JSON error on stderr, over a wrong command line.
json_error() {
  [ "$code" = 14 ] && [ ! -s "$tmp/out" ] && object "$tmp/err" '.error | .code == "invalid_argument"
    and (.message | type == "string" and length > 0) and .retryable == false
    and (.hint == null or (.hint | type == "string"))'
}
error_shape='{"error": {"code": "invalid_argument", "message", "retryable": false, …}} on one line of stderr'

# No module has this command or option.
none=xyzzy

run --version
cp "$tmp/out" "$tmp/version"
name=$(sed -n '1s/ .*//p' "$tmp/out")
module=${name#propel-}
check "--version" "propel-NAME VERSION on stdout, exit code 0"
case $name in
  propel | propel-*) { answered && grep -Eq '^[^ ]+ [0-9]+\.[0-9]+[^ ]*$' "$tmp/version"; } || wrong ;;
  *) wrong ;;
esac
verdict

run --help
cp "$tmp/out" "$tmp/help"
# `propel` lists the installed modules there, and its own commands under another heading.
heading=Commands:
[ "$name" != propel ] || heading=Platform:
commands=$(awk -v heading=$heading '
  $0 ~ "^" heading { on = 1; next }
  /^[^ ]/ || /^ *$/ { on = 0 }
  on && /^  [a-z][a-z0-9-]*  / && $1 != "help" { print $1 }' "$tmp/help" | tr -d '\r')
check "the help lists the subcommands" "'$heading', and under it lines of two spaces, the name, two spaces, what it does"
[ -n "$commands" ] || wrong
# Any other line there would be a command that isn't checked.
awk -v heading=$heading '
  $0 ~ "^" heading { on = 1; next }
  /^[^ ]/ || /^ *$/ { on = 0 }
  on && !/^  [a-z][a-z0-9-]*  +[^ ]/ { print "    " $0 }' "$tmp/help" >> "$tmp/wrong"
verdict

check "help" "-h, --help and help print the help on stdout, exit code 0, also for each subcommand; 'help COMMAND' is 'COMMAND --help'"
for args in -h --help help; do
  run "$args"
  answered || wrong
done
for c in $commands; do
  run "$c" -h
  answered || wrong
  cat "$tmp/out" >> "$tmp/help"
  run "$c" --help
  answered || wrong
  cat "$tmp/out" >> "$tmp/help"
  cp "$tmp/out" "$tmp/of-command"
  run help "$c"
  { answered && cmp -s "$tmp/of-command" "$tmp/out"; } || wrong
done
verdict

check "--version after a subcommand" "what --version alone prints, exit code 0"
for c in $commands; do
  run "$c" --version
  { answered && cmp -s "$tmp/version" "$tmp/out"; } || wrong
done
verdict

check "short options" "none but -q -v -h -y -f"
sed -n 's/^ *\(-[A-Za-z0-9]\)[ ,].*/    \1/p' "$tmp/help" | sort -u | grep -v -- '-[qvhyf]$' > "$tmp/wrong"
verdict

check "a wrong command or option" "exit code 14, an error on stderr that names it, nothing on stdout"
run $none
refused $none || wrong
for c in '' $commands; do
  run ${c:+"$c"} --$none
  refused "--$none" || wrong
done
verdict

check "the same with --json" "exit code 14, $error_shape"
run --json $none
json_error || wrong
for c in '' $commands; do
  run ${c:+"$c"} --json --$none
  json_error || wrong
done
verdict

# Whether $option was taken, by the last run's error over the wrong option.
taken() {
  if [ $option = --json ]; then json_error || return 1; fi
  refused "--$none" && ! grep -v '^ *Usage:' "$tmp/err" | grep -qF -e "$option"
}
# The wrong option at the end keeps the command from running: only that one may be refused.
for option in -q --quiet -v --verbose --json --host; do
  value=''
  [ $option != --host ] || value=http://127.0.0.1:1
  check "$option" "taken before and after each subcommand (the error is about --$none alone$([ $option != --json ] || echo ', and in JSON'))"
  for c in $commands; do
    run $option ${value:+"$value"} "$c" --$none
    taken || wrong
    run "$c" $option ${value:+"$value"} --$none
    taken || wrong
  done
  verdict
done

check "--json without a subcommand" "one JSON object on one line of stdout and exit code 0, or exit code 14 and $error_shape"
run --json
{ [ "$code" = 0 ] && object "$tmp/out" true; } || json_error || wrong
verdict

failures=1
statuses='"pass", "warn", "fail", "skip"'
if [ "$name" = propel ]; then
  check "doctor --json" "one JSON object on one line of stdout with its checks, exit code 1 (or 13 without a runtime) if one failed, else 0"
  statuses="$statuses, \"info\""
  failures=1,13
  id=true
  run doctor --json
else
  check "PROPEL_JSON=1" "the same as --json: exit code 14, $error_shape"
  export PROPEL_JSON=1
  run --$none
  unset PROPEL_JSON
  json_error || wrong
  verdict

  check "PROPEL_QUIET=1, PROPEL_VERBOSE=1" "the same as -q and -v: the error is about --$none alone"
  export PROPEL_QUIET=1
  run --$none
  unset PROPEL_QUIET
  refused "--$none" || wrong
  export PROPEL_VERBOSE=1
  run --$none
  unset PROPEL_VERBOSE
  refused "--$none" || wrong
  verdict

  check "--doctor --json" "within 10 seconds {\"checks\": [{\"id\": \"$module.…\", \"title\", \"status\", \"summary\", \"fix\"?, \"detail\"?}]} on one line of stdout, exit code 1 if one failed, else 0"
  id="(.id | startswith(\"$module.\"))"
  # `propel doctor` waits no longer.
  seconds=10
  run --doctor --json
fi
object "$tmp/out" ".checks | type == \"array\" and length > 0 and all(.[];
    $id and ([.id, .title, .summary] | all(type == \"string\")) and (.status | IN($statuses))
    and ([.fix, .detail] | all(type == \"string\" or . == null)))
  and (any(.[]; .status == \"fail\") == ($code != 0)) and ($code | IN(0, $failures))" || wrong
verdict

check "no terminal" "no colours and no moving lines"
esc=$(printf '\033')
grep "$esc" "$tmp/all" | head -n 5 | tr "$esc" '^' | sed 's/^/    /' > "$tmp/wrong"
verdict

check "words" "propel-engine is named nowhere"
grep -n 'propel-engine' "$tmp/all" | head -n 5 | cut -c 1-300 | sed 's/^/    /' > "$tmp/wrong"
verdict

if [ "$failed" -gt 0 ]; then
  echo "check-module: $failed of $checks checks failed for $name (docs/module-contract.md in propelmc/propel)"
  exit 1
fi
echo "check-module: $name passes all $checks checks"
