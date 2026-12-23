#!/bin/sh
set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/.." && pwd)
cd "$repo_root"

for tool in cargo dpkg-deb rustc ar gpg md5sum sha1sum; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "error: $tool not found" >&2
        exit 1
    fi
done

host=$(rustc -vV | sed -n 's/^host: //p')
if [ "$host" != "aarch64-linux-android" ]; then
    echo "error: build on aarch64 Termux (rust host is $host)" >&2
    exit 1
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/gradle-tui-deb.XXXXXX")
trap 'rm -rf "$work"' EXIT HUP INT TERM

mkdir -p "$work/out"
cargo deb -q --variant termux --no-dbgsym --no-separate-debug-symbols -o "$work/out"

set -- "$work/out"/*.deb
if [ "$#" -ne 1 ] || [ ! -f "$1" ]; then
    echo "error: expected exactly one .deb in $work/out" >&2
    exit 1
fi
built_deb=$1

pkgdir="$work/pkg"
dpkg-deb -R "$built_deb" "$pkgdir"

control="$pkgdir/DEBIAN/control"
sed -i 's/^Architecture: .*/Architecture: aarch64/' "$control"

prefix="$pkgdir/data/data/com.termux/files/usr"
if [ -d "$pkgdir/usr" ]; then
    mkdir -p "$prefix"
    cp -R -p "$pkgdir/usr/." "$prefix/"
    rm -rf "$pkgdir/usr"
fi

for entry in "$pkgdir"/* "$pkgdir"/.[!.]* "$pkgdir"/..?*; do
    [ -e "$entry" ] || continue
    case ${entry##*/} in
        DEBIAN|data) ;;
        *)
            echo "error: unexpected payload outside Termux prefix: $entry" >&2
            exit 1
            ;;
    esac
done

if [ ! -x "$prefix/bin/gradle-tui" ]; then
    echo "error: missing $prefix/bin/gradle-tui" >&2
    exit 1
fi

package=$(dpkg-deb -f "$built_deb" Package)
version=$(dpkg-deb -f "$built_deb" Version)
out_dir="$repo_root/target/debian"
mkdir -p "$out_dir"
output="$out_dir/${package}_${version}_aarch64.deb"
dpkg-deb --root-owner-group -b "$pkgdir" "$output"

keyid=$(git config --get user.signingkey 2>/dev/null || true)
if [ -z "$keyid" ]; then
    keyid=$(gpg --list-secret-keys --with-colons 2>/dev/null | awk -F: '$1 == "sec" { print $5; exit }')
fi
if [ -z "$keyid" ]; then
    echo "error: no GPG secret key found for signing $output" >&2
    exit 1
fi

signer=$(gpg --list-keys --with-colons "$keyid" 2>/dev/null | awk -F: '$1 == "uid" { print $10; exit }')
[ -n "$signer" ] || signer=$keyid

{
    printf 'Version: 4\n'
    printf 'Signer: %s\n' "$signer"
    printf 'Date: %s\n' "$(LC_ALL=C date)"
    printf 'Role: builder\n'
    printf 'Files: \n'
    ar t "$output" | while IFS= read -r member; do
        ar p "$output" "$member" > "$work/member"
        md5=$(md5sum "$work/member" | awk '{print $1}')
        sha1=$(sha1sum "$work/member" | awk '{print $1}')
        size=$(wc -c < "$work/member" | tr -d ' ')
        printf '\t%s %s %s %s\n' "$md5" "$sha1" "$size" "$member"
    done
} > "$work/digests"

gpg --openpgp --armor --clearsign --default-key "$keyid" \
    --output "$work/digests.asc" "$work/digests"
gpg --batch --verify "$work/digests.asc" >/dev/null 2>&1 || {
    echo "error: GPG verification failed for $output" >&2
    exit 1
}

sig_size=$(wc -c < "$work/digests.asc" | tr -d ' ')
printf '%-16s%-12s%-6s%-6s%-8s%-10s`\n' \
    '_gpgbuilder' "$(date +%s)" 0 0 100644 "$sig_size" >> "$output"
cat "$work/digests.asc" >> "$output"
if [ $((sig_size % 2)) -ne 0 ]; then
    printf '\n' >> "$output"
fi

echo "Wrote $output"
echo "Signed with $keyid"
