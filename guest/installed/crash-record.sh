#!/bin/sh
# Records a program that crashed, on OpenRC; systemd-coredump does it on systemd.
#
# The kernel starts this (kernel.core_pattern in 50-coredump.conf) with the
# program's memory, the core, on standard input:
#   crash-record PID UID GID SIGNAL TIME DUMPABLE THREAD-NAME
# It writes to the system log and to /var/lib/crashes, which only root reads: a
# text report and the compressed core. Without arguments (the hourly job) it
# only removes old records.
#
# Everything about the program is its own word: its name, its command line and
# its memory. Only plain characters are passed on, and root never parses a core.

PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
export PATH LC_ALL
umask 077

dir=/var/lib/crashes
part=$dir/.$$.part
mib=1048576
# A core is kept up to core_max, and read for its stack up to read_max: the
# main thread's stack is near the end of a core.
core_max=$((1024 * mib))
read_max=$((4096 * mib))
total_max=$((1024 * mib))

# Records go after 14 days, and the oldest ones when they take more than
# total_max or are more than 1000 files. The names begin with the time.
clean_up() {
    cd "$dir" 2>/dev/null || return 0
    find . -type f -mtime +13 -exec rm -f {} +
    # Left by a run that was killed: its process is gone.
    for left in .*.part; do
        owner=${left#.} owner=${owner%.part}
        grep -qs crash-record "/proc/$owner/cmdline" || rm -f "$left"
    done
    find . -type f -name '[0-9]*' -exec stat -c '%s %n' {} + | sort -r -k 2 |
        awk -v max="$total_max" '{ size += $1 } NR > 2 && (size > max || NR > 1000) { print $2 }' |
        xargs -r rm -f
    cd /
}

if [ "$#" -ne 7 ]; then
    clean_up
    exit 0
fi

# The kernel gives no output, and a file opened in its place would get messages.
exec >/dev/null 2>&1
pid=$1 uid=$2 gid=$3 signal=$4 time=$5 dumpable=$6 thread=$7
trap 'rm -f "$part"' EXIT
trap 'exit 1' HUP INT TERM

# Standard input as one printable line of at most $1 characters.
one_line() { tr '\n\t' '  ' | tr -c ' -~' '?' | cut -c "1-$1" | sed 's/ *$//'; }

exe=$(readlink "/proc/$pid/exe")
name=${exe% (deleted)}
name=${name##*/}
name=$(printf '%s' "${name:-$thread}" | tr -c 'A-Za-z0-9._+-' _ | cut -c 1-40)
name=${name:-unknown}
exe=$(printf '%s' "${exe:-unknown}" | one_line 200)
thread=$(printf '%s' "$thread" | one_line 20)
command=$(head -c 4096 "/proc/$pid/cmdline" | tr '\0' ' ' | one_line 1000)
# reclogin's guest: nothing of its memory or its command line outlives the
# session (docs/reclogin-guest.md, R3).
guest=""
if [ "$uid" = 60600 ]; then guest=1 command="not kept for the guest"; fi
case $(kill -l "$signal") in
    [A-Z]*) signal="SIG$(kill -l "$signal") ($signal)" ;;
esac
record=$dir/$(date -u -d "@$time" +%Y-%m-%dT%H%M%SZ).$name.$pid

# The core goes into a file without a name, so nothing is left of it whatever
# happens. At least 15% of the disk stays free, with the compressed core
# beside this one (keep). On a live system /var is RAM.
#
# One run at a time, from here until its core is compressed: another would
# count the same free space, and the kernel's limit (kernel.core_pipe_limit)
# ends when the program does. A run that waits too long records only the text.
size=0 core="" room=0
if ! mkdir -p "$dir"; then
    core="not kept, $dir cannot be written"
elif ! { exec 9<"$dir" && timeout 20 flock 9; }; then
    core="not kept, another crash was still being recorded"
else
    room=$(df -Pk "$dir" | awk 'NR == 2 { print $2, $4 }' |
        { read -r all free && echo $(((free - all / 100 * 15) * 1024)); })
    room=${room:-0}
fi
[ "$room" -le "$read_max" ] || room=$read_max
if [ -e /live-boot-marker ] && [ "$room" -gt $((256 * mib)) ]; then room=$((256 * mib)); fi
keep=$((room / 2))
[ "$keep" -le "$core_max" ] || keep=$core_max
if [ -n "$core" ]; then
    :
elif [ "$room" -le 0 ]; then
    core="not kept, the disk is too full"
elif ! true >"$part"; then
    core="not kept, $dir cannot be written"
else
    # The group is what lets the stack's reader below open it.
    reader=65000 group=65000
    if [ "$uid" -ge 1000 ] && [ "$dumpable" = 1 ]; then reader=$uid group=$gid; fi
    chown "0:$group" "$part"
    chmod 0640 "$part"
    exec 3>"$part" 4<"$part"
    rm -f "$part"
    timeout 60 head -c $((room + 1)) >&3 || core="not kept, it could not be written"
    exec 3>&-
    size=$(stat -L -c %s /proc/self/fd/4)
    if [ "$size" -eq 0 ]; then
        core="none, the kernel gave no memory"
    elif [ -n "$core" ]; then
        :
    elif [ -e /live-boot-marker ]; then
        core="not kept on a live system"
    elif [ -n "$guest" ]; then
        core="not kept for the guest"
    elif [ "$size" -gt "$keep" ]; then
        core="not kept, it is larger than the $((keep / mib)) MiB there is room for"
    fi
fi

# The stack, read by the program's own user. A system account's program and one
# with more rights than its user (dumpable is not 1) are read by an id that no
# account has, so nobody else can reach their memory through the reader.
stack=""
if [ "$size" -gt 0 ]; then
    set -- --core=/proc/self/fd/4 --module --build-id
    # Only the program's own user gets at its files through /proc: the program
    # as it was started, and those of a container. For another reader a
    # container has no files, since this system's would give wrong names.
    root=/var/empty
    if [ "$reader" = "$uid" ] && [ -e "/proc/$pid/exe" ]; then
        set -- "$@" "--executable=/proc/$pid/exe"
        root=/proc/$pid/root
    fi
    if [ -e "/proc/$pid/root" ] && [ "$(stat -L -c %d:%i "/proc/$pid/root")" != "$(stat -c %d:%i /)" ]; then
        set -- "$@" "--sysroot=$root"
    fi
    stack=$(timeout -k 2 20 setpriv --reuid "$reader" --regid "$group" --clear-groups --no-new-privs \
        --inh-caps=-all --bounding-set=-all eu-stack "$@" </dev/null 2>&1 9<&- |
        head -c 1048576 | tr -c '\n -~' '?' | cut -c 1-300 | awk -v name="$name" '
        # A frame that repeats is a function that calls itself, or the end of a
        # thread, where musl does not say that the stack ends.
        /^#/ {
            again = ($2 == last); last = $2
            if (again) { times++; next }
            sub(/ - exe$/, " - " name)
        }
        /^ / && again { next }
        times { print "    (" times " more times)"; times = 0 }
        { print }')
fi
case $stack in
    *'#0 '*) ;;
    *) stack="There is no stack.${stack:+ eu-stack says:
$stack}" ;;
esac

# Nothing more is needed from the program: let the kernel end it.
exec </dev/null
[ -z "$core" ] || exec 4<&- 9<&-

# The log gets the thread that crashed, which is the first one.
{
    printf '%s[%s] of user %s crashed with %s: %s\n' "$name" "$pid" "$uid" "$signal" "$exe"
    printf '%s\n' "$stack" | awk '
        function out() { if (frame != "") print "  " substr(frame, 1, 180); frame = "" }
        /^TID / && threads++ { exit }
        /^#/ { out(); if (++frames > 30) exit; frame = $0; if (/ - /) sub(/0x[0-9a-f]+ */, "", frame); next }
        /^ +\[.*\+0x[0-9a-f]+$/ { sub(/.*\+/, "+"); frame = frame " " $0 }
        /^There is no stack/ { print "  There is no stack." }
        END { out() }'
} | logger -t crash-record -p daemon.err

if {
    printf 'Program:  %s\nCommand:  %s\nThread:   %s\n' "$exe" "$command" "$thread"
    printf 'Process:  %s of user %s\nSignal:   %s\n' "$pid" "$uid" "$signal"
    printf 'Time:     %s\n\n%s\n\n' "$(date -d "@$time" '+%Y-%m-%d %H:%M:%S %z')" "$stack"
} >"$part" && mv "$part" "$record.txt"; then
    said="report: $record.txt"
else
    rm -f "$part"
    said="report: not kept, $dir cannot be written"
fi

if [ -z "$core" ]; then
    if gzip -1 </proc/self/fd/4 >"$part" && mv "$part" "$record.core.gz"; then
        core=$record.core.gz
    else
        rm -f "$part"
        core="not kept, the disk is full"
    fi
fi
exec 4<&- 9<&-
[ ! -e "$record.txt" ] || printf 'Core:     %s\n' "$core" >>"$record.txt"
printf '%s[%s] %s\n%s[%s] core: %s\n' "$name" "$pid" "$said" "$name" "$pid" "$core" |
    logger -t crash-record -p daemon.err
clean_up
