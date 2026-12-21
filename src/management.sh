# Included in the authenticated session. Never interpret text as options or shell code.
existing() {
  [[ $1 == /* && $(realpath -e -- "$1") == "$1" ]] || return 2
  check_fs "$uuid" "$1" -T
}
destination() {
  local parent
  parent=$(dirname -- "$1") || return 2
  [[ $1 == /* && ! -e $1 && ! -L $1 && $(realpath -m -- "$1") == "$1" && -d $parent ]] || return 2
  existing "$parent"
}
block_device() {
  [[ $1 == /dev/* && -b $1 && $(realpath -e -- "$1") == /dev/* ]]
}
management() {
  [[ $# == 6 ]] || return 2
  local op=$1 uuid=$2 m=$3 a=$4 b=$5 c=$6
  check_fs "$uuid" "$m" || return
  case "$op" in
    create|swap) destination "$a" || return ;;
    snapshot|snapshot-ro) existing "$a" && destination "$b" || return ;;
    show|delete|ro|rw|default|quota|du|defrag|compress|send) existing "$a" || return ;;
  esac
  case "$op" in
    create) btrfs subvolume create "$a" ;;
    show) btrfs subvolume show "$a" ;;
    delete)
      [[ $a != "$m" ]] && ! findmnt -n -M "$a" >/dev/null || return 2
      btrfs subvolume delete -c "$a" ;;
    snapshot) btrfs subvolume snapshot "$a" "$b" ;;
    snapshot-ro) btrfs subvolume snapshot -r "$a" "$b" ;;
    ro|rw) local flag=false; [[ $op == ro ]] && flag=true
      btrfs property set -t subvol "$a" ro "$flag" ;;
    default) btrfs subvolume set-default "$a" ;;
    quota) [[ $b =~ ^(none|[1-9][0-9]*[kKmMgGtT]?)$ ]] || return 2
      btrfs subvolume show "$a" >/dev/null && btrfs qgroup limit "$b" "$a" ;;
    stale) btrfs qgroup clear-stale "$m" ;;
    label) [[ $a != -* && ${#a} -le 255 ]] || return 2
      btrfs filesystem label "$m" "$a" ;;
    resize) [[ $a =~ ^([1-9][0-9]*:)?(max|[+-]?[1-9][0-9]*[kKmMgGtT]?)$ ]] || return 2
      btrfs filesystem resize -- "$a" "$m" ;;
    du) btrfs filesystem du -s "$a" ;;
    sync) btrfs filesystem sync "$m" ;;
    defrag) btrfs filesystem defragment -r "$a" ;;
    compress) btrfs filesystem defragment -r -czstd "$a" ;;
    swap) [[ $b =~ ^[1-9][0-9]*[kKmMgG]$ ]] || return 2
      btrfs filesystem mkswapfile -s "$b" "$a" ;;
    scrub) [[ $a =~ ^[0-9]+[kKmMgG]?$ ]] || return 2
      btrfs scrub limit -a -l "$a" "$m" ;;
    devices) btrfs filesystem show "$m" ;;
    reset) btrfs device stats -z "$m" ;;
    add) block_device "$a" || return 2
      btrfs device add "$a" "$m" ;;
    remove) [[ $a =~ ^[1-9][0-9]*$ ]] || return 2
      btrfs device remove "$a" "$m" ;;
    replace) [[ $a =~ ^[1-9][0-9]*$ ]] && block_device "$b" || return 2
      btrfs replace start -B "$a" "$b" "$m" ;;
    raid) [[ $a =~ ^(single|dup|raid0|raid1|raid10|raid1c3|raid1c4)$ ]] || return 2
      btrfs balance start "-dconvert=$a,soft" "$m" ;;
    send)
      [[ $b == /* && ! -e $b && ! -L $b && $(realpath -m -- "$b") == "$b" ]] || return 2
      set -C
      if [[ -n $c ]]; then
        existing "$c" && btrfs send -p "$c" "$a" > "$b"
      else
        btrfs send "$a" > "$b"
      fi ;;
    receive)
      [[ $a == /* && -f $a && $(realpath -e -- "$a") == "$a" && -d $b ]] || return 2
      existing "$b" && btrfs receive -f "$a" "$b" ;;
    *) return 2 ;;
  esac
}
management_job() {
  local rc=0
  management "$@" </dev/null || rc=$?
  if (( rc == 0 )); then echo '@@END@@'; fi
  return "$rc"
}
