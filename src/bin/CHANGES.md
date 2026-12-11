# uutils-extra: changes

Dependencies used (all already in the project): `libc`, `regex`, `goblin` (ldd, file). No new crates.
No code is specific to an architecture or libc; every `libc::` symbol was checked in the libc
sources to exist for glibc, musl and Android.

## Rewritten / improved
- **grep**: BRE by default (-G), -E -F -P, -A/-B/-C/-NUM, -f, -b, -z/-Z, -T, -L, --label, --color
  (GREP_COLORS), --include/--exclude/--exclude-dir/--exclude-from, -r/-R, -d/-D, binary files,
  invalid UTF-8, back-references, -w with GNU semantics, option abbreviations, streaming.
- **sed**: real engine: { } blocks, hold space (h H g G x), n N D P, labels b t T, a i c, r R w W,
  y, l, =, q Q (exit codes), e, F, z, s flags (g p N i m e w), \U \L \u \l \E, addresses
  (first~step, addr,+N, addr,~N, 0,/re/, I M, !), -n -e -f -E -i[SUF] -s -z -u -l --posix --sandbox.
- **find**: -printf/-fprintf, -prune, -quit, -execdir/-ok/-okdir, -exec {} +, -L/-H/-P, -xdev,
  -newerXY, -regextype, -samefile, -links, -inum, -perm (symbolic), -user/-group/-nouser/-nogroup,
  -fstype, -readable/-writable/-executable, -used, -daystart, -ls/-fls, -fprint, ',' operator, ...
- **pgrep / pkill**: one shared engine (pkill.rs includes pgrep.rs): -a -c -d -e -F -g -G -i -n -o
  -O -P -r -s -t -u -U -v -w -x -A -H --cgroup --ns/--nslist, signal names via libc.
- **dmesg**: the old version printed nothing (it expected an invented record format). Now reads
  /dev/kmsg (syslog(2) fallback); -T -t -x -r -k -u -l -f -L -J -d -e -H -w -W -c -C -D -E -n -F -S
  --since --until --time-format.
- **who**: GNU column layout, local time (was UTC), -a -b -d -H -l -m -p -q -r -s -t -T -u,
  `who am i`, term/exit of dead processes.
- **free**: procps-ng layout; -h --si -b -k -m -g --kilo..--pebi -l -L -t -v -w -s -c, combined flags.
- **file**: ELF details (type, arch, interpreter, BuildID, ABI, stripped), broken symlinks,
  device numbers, padding of names, -f -0 -E -N -F, combined short options, "cannot open" format.
- **ldd**: transitive dependencies, ld.so.conf, RPATH/RUNPATH/$ORIGIN, architecture check,
  stderr + exit status 1 for non-dynamic files.
- **getconf**: full variable table (sysconf, pathconf, limits), -a, -v.
- **which**: combined flags, --skip-dot --skip-tilde --show-dot --show-tilde --tty-only.
- **command**: combined flags (-pv), several names with -v/-V.
- **clear**: -x -T -V.
- **wait**: zombies now count as exited; fixed its test module (did not compile).

## New
- **tar** (create/list/extract; ustar, GNU long names, pax; built-in gzip; bzip2/xz/zstd through the
  external programs, like GNU tar), **xxd**, **pidof**, **killall**, **watch**.
  curl/wget were not added: they need TLS, which is not simple in pure Rust without new crates.

## Notes
- `ps` and `kvi` were not touched. `ps` panics on a closed pipe (`ps aux | head -1`) and its
  `main -> ExitCode` return value is discarded by the multicall's `dispatch` (the same happened with
  `command` and `ldd`; both now call `process::exit` themselves).
