# TODO

### Missing/Intened/Maybe
- curl
- strings

### grep
```bash
objdump -d "$LIB" | grep -B 5 -A 5 -E '211e0|211e8|211ff' | head -45
grep: unknown option: -B
```

### find
```bash
find / -xdev -uid 1001 -ls
find: unknown expression: -xdev

find / -uid 1001 -ls
find: unknown expression: -uid

find / -gid 1001 -ls
find: unknown expression: -gid
```

### Kvi
- Add a local filters inside KVI to try to detect credentials and sensible info when user activates AI code completion to prevent request being send. (Alert the user and ask for confirmation. Also add option to autoconfirm in settings in case the user is working with mock data and the confirm is anoying. 
- Improve visual mode (to slow) and accept comands like G (test if yank works between buffers)
