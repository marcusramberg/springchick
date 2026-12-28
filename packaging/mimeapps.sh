#!/bin/sh
# The springchick desktop's own mimeapps.list, on stdout: every file type in
# shared-mime-info's freedesktop.org.xml ($1) opens in Rex. An app that claims
# a type comes before one that claims its parent, so each has to be named.
set -eu
echo '[Default Applications]'
{
  sed -n 's/.*<\(mime-type\|alias\) type="\([^"]*\)".*/\2/p' "$1"
  # What `file` calls an empty one.
  echo inode/x-empty
} | grep -v '^\(x-content\|x-scheme-handler\)/' |
  grep -v '^inode/\(blockdevice\|chardevice\|fifo\|socket\|symlink\)$' |
  sort -u | sed 's/$/=springchick-files.desktop/'
