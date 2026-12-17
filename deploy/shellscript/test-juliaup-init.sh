#!/bin/sh
# Checks which downloader juliaup-init.sh picks. Stub curl and wget log their
# arguments and fail, so nothing is downloaded.
#
#     sh deploy/shellscript/test-juliaup-init.sh

set -u

script="$(cd "$(dirname "$0")" && pwd)/juliaup-init.sh"
sh="$(command -v sh)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Link the tools juliaup-init.sh needs into one directory, so that PATH can
# leave out the host's own curl and wget.
tools="$tmp/tools"
mkdir "$tools"
for cmd in uname chmod mkdir rm rmdir ln cat tty head tail grep cut ps xargs sysctl; do
    _tool="$(command -v "$cmd")" || continue
    ln -s "$_tool" "$tools/$cmd"
done

# The script leaves its download directory behind when the download fails.
# Create it inside $tmp: macOS mktemp ignores TMPDIR.
cat > "$tools/mktemp" <<EOF
#!/bin/sh
exec $(command -v mktemp) -d "$tmp/download.XXXXXX"
EOF
chmod +x "$tools/mktemp"

# stub DIR NAME: put a NAME into DIR that logs its arguments and fails with
# curl's "Failure writing output" status.
stub() {
    mkdir -p "$1"
    cat > "$1/$2" <<EOF
#!/bin/sh
echo "$2 \$*" >> "$tmp/calls"
exit 23
EOF
    chmod +x "$1/$2"
}

stub "$tmp/usr/bin" curl
stub "$tmp/snap/bin" curl
stub "$tmp/wget" wget

failures=0

# run DIRS: run juliaup-init.sh -y with DIRS before the tools on PATH.
run() {
    : > "$tmp/calls"
    PATH="$1:$tools" "$sh" "$script" -y > "$tmp/out" 2>&1
}

# check NAME COMMAND...: report whether COMMAND succeeds.
check() {
    _name="$1"
    shift
    if "$@"; then
        echo "ok - $_name"
        return
    fi
    echo "FAIL - $_name"
    sed 's/^/    out: /' "$tmp/out"
    sed 's/^/    calls: /' "$tmp/calls"
    failures=$((failures + 1))
}

lacks() {
    ! grep -q "$@"
}

run "$tmp/usr/bin"
check "curl outside snap downloads" grep -q '^curl .*--output' "$tmp/calls"

run "$tmp/snap/bin:$tmp/wget"
check "snap curl with wget: wget downloads" grep -q '^wget .* -O ' "$tmp/calls"
check "snap curl with wget: curl is not run" lacks '^curl' "$tmp/calls"

run "$tmp/snap/bin"
_status=$?
check "snap curl without wget: exit 1" [ "$_status" -eq 1 ]
check "snap curl without wget: nothing is run" [ ! -s "$tmp/calls" ]
check "snap curl without wget: tells how to replace curl" grep -q 'sudo snap remove curl' "$tmp/out"

[ "$failures" -eq 0 ]
