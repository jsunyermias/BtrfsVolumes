#!/bin/bash
# Fedora x86_64 integration test. Only disposable images are attached to QEMU.
set -euo pipefail
src=$(cd "$(dirname "$0")/../src" && pwd)
kernel=${KERNEL:-$(ls /usr/lib/modules/*/vmlinuz | sort -V | tail -1)}
test -r "$kernel"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir -p root/{bin,dev,etc,proc,sys,tmp,mnt,run}
for cmd in bash mount umount mkfs.btrfs btrfs findmnt blkid sed head tail realpath dirname mkdir cat sync sleep grep ln; do
    f=$(type -P "$cmd")
    cp -L "$f" "root/bin/$cmd"
    ldd "$f" | awk '/=> \// {print $3} /^\s*\// {print $1}' >>libs
done
sort -u libs | xargs cp -L --parents -t root
ln -s bash root/bin/sh
cp "$src/management.sh" root/
sed -n '/^fs_of() {{/,/^# scrub action/{ /^# scrub action/d; s/{{/{/g;s/}}/}/g;p; }' "$src/session.rs" >root/fs.sh
grep -q 'check_fs()' root/fs.sh
cat > root/init <<'GUEST'
#!/bin/bash
export PATH=/bin LC_ALL=C
mount -t devtmpfs devtmpfs /dev
exec </dev/console >/dev/console 2>&1
set -eu
trap 'echo "VM EXIT $?"; echo o >/proc/sysrq-trigger; sleep 60' EXIT
mount -t proc proc /proc
ln -s /proc/self/fd /dev/fd
mount -t sysfs sysfs /sys
source /fs.sh
source /management.sh
umask 077
mkfs.btrfs -q -f /dev/vda
mount /dev/vda /mnt
id=$(blkid -s UUID -o value /dev/vda)
echo "Testing $id"
run() {
    echo "TEST $*"
    ( management_job "$1" "$id" /mnt "${2-}" "${3-}" "${4-}" )
}
run devices
run label Example
run create '/mnt/a b'
echo hello >'/mnt/a b/file'
run show '/mnt/a b'
run du '/mnt/a b'
run snapshot-ro '/mnt/a b' /mnt/base
run snapshot '/mnt/a b' /mnt/copy
run ro /mnt/copy
btrfs property get -t subvol /mnt/copy ro | grep -qx 'ro=true'
run rw /mnt/copy
btrfs property get -t subvol /mnt/copy ro | grep -qx 'ro=false'
run send /mnt/base /tmp/full
echo goodbye >'/mnt/a b/file'
run snapshot-ro '/mnt/a b' /mnt/later
run send /mnt/later /tmp/delta /mnt/base
run delete /mnt/later
run delete /mnt/base
mkdir /mnt/restore
run receive /tmp/full /mnt/restore
run receive /tmp/delta /mnt/restore
grep -qx goodbye /mnt/restore/later/file
run defrag /mnt/copy
run compress /mnt/copy
run default /mnt/copy
btrfs subvolume get-default /mnt | grep -q 'path copy'
run sync
run scrub 50M
run scrub 0
run reset
run resize -32M
run resize max
btrfs quota enable /mnt
btrfs quota rescan -w /mnt
run quota /mnt/copy 64M
run quota /mnt/copy none
run stale
run swap /mnt/swap 16M
run add /dev/vdb
run raid raid1
btrfs filesystem df /mnt | grep -q 'Data, RAID1'
run replace 2 /dev/vdc
btrfs filesystem show /mnt | grep -q '/dev/vdc'
run raid single
run remove 2
btrfs filesystem show /mnt | grep -q 'Total devices 1'
run devices
umount /mnt
echo BTRFS_TEST_OK
GUEST
chmod +x root/init
(cd root && find . -print0 | cpio --quiet --null -o -H newc --owner=0:0) >initrd
drives=()
for i in 1 2 3; do
    truncate -s 1G "$i.img"
    drives+=(-drive "file=$i.img,format=raw,if=virtio")
done
timeout 240 qemu-system-x86_64 -accel tcg -cpu max -m 1024 -nic none -no-reboot -display none -serial stdio \
    -kernel "$kernel" -initrd initrd -append 'console=ttyS0 quiet panic=1 rdinit=/init' "${drives[@]}" | tee log
grep -q '^BTRFS_TEST_OK' log
grep -q '^VM EXIT 0' log
if grep -q 'Kernel panic' log; then exit 1; fi
