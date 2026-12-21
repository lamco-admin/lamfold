#!/bin/sh
# A tree of varied modes and owners, made from pseudo definitions so that no
# root is needed, and unsquashfs's numeric listing of the result to check the
# reader against. The 3,000 files have their own uid and gid, which takes the id
# table past its first metadata block.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d /var/tmp/lamfold-attrs.XXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir "$work/tree"
{
    echo 'modes d 755 0 0'
    for m in 0000 0400 0644 0755 0777 1644 1755 2755 2644 4755 4644 6711 7777; do
        echo "modes/f$m f $m 1000 100 echo $m"
        echo "modes/d$m d $m 0 4294967294"
    done
    echo 'kinds d 755 0 0'
    echo 'kinds/chr c 620 0 5 5 1'
    echo 'kinds/blk b 660 0 6 8 17'
    echo 'kinds/fifo i 640 1 2 f'
    echo 'kinds/sock i 750 3 4 s'
    echo 'kinds/link s 777 65534 65534 ../modes/f0644'
    echo 'times d 755 0 0'
    echo 'times/epoch F 0 644 0 0 echo a'
    echo 'times/old F 123456789 644 0 0 echo b'
    echo 'times/late F 4000000000 644 0 0 echo c'
    echo 'owners d 755 0 0'
    i=0
    while [ $i -lt 3000 ]; do
        echo "owners/$i f 600 $((100000 + i)) $((200000 + i)) true"
        i=$((i + 1))
    done
} >"$work/pseudo"
mksquashfs "$work/tree" "$work/attrs.sqfs" -pf "$work/pseudo" -comp gzip \
    -mkfs-time 0 -root-time 1700000000 -root-mode 1755 -root-uid 7 -root-gid 8 -noappend -no-xattrs -quiet -no-progress
TZ=UTC unsquashfs -lln -d '' "$work/attrs.sqfs" >"$work/attrs.lln"
zstd -19 -q -f "$work/attrs.sqfs" -o "$here/attrs.sqfs.zst"
zstd -19 -q -f "$work/attrs.lln" -o "$here/attrs.lln.zst"
