# History

Every printed label is kept, so it can be printed again.

```sh
printlabel history                   # list, most recently printed first
printlabel history mp4               # names containing "mp4"
printlabel history show 1            # details and image of the last label
printlabel history rename 1 'NAS'    # rename it
printlabel history rm 1              # delete it
printlabel reprint                   # pick one with fzf, with image preview
printlabel reprint 1                 # the last label again
printlabel reprint mp4 --count 2     # the label whose name contains "mp4"
printlabel --name 'NAS power' --image nas.png
```

List numbers stay those of the full list when filtering, so `reprint N`
prints what `history` showed as N. `--history` and `--reprint` are the flag
forms. To print the word "history" or "reprint", use `printlabel -- history`.

## Storage

Each label is stored once, as `<name>_<id>.png` plus a `.meta` file, in
`PRINTLABEL_HISTORY_DIR` (or `--history-dir`), by default
`${XDG_CACHE_HOME:-~/.cache}/printlabel/history`. Printing the same image
again updates its timestamp and print count. The name defaults to the label
text, the QR text, the NetBox object or the image file name; `--name`
overrides it.

Skip recording with `--no-history` or `PRINTLABEL_HISTORY=0`.
