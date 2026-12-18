# Capture a change on one machine, then bring it onto the other.
Type "on mini"
Enter
Show

Type "# mini changed its git config: capture it and share it"
Sleep 600ms
Enter
Type "dotlens"
Enter
Sleep 3s
Type "c"
Sleep 2.5s
Enter
Sleep 1.5s
Type "P"
Sleep 2.5s
Enter
Sleep 2s
Type "q"
Sleep 500ms
Type "q"
Sleep 300ms

Hide
Type "on laptop"
Enter
Show

Type "# on laptop: bring in mini's change"
Sleep 600ms
Enter
Type "dotlens"
Enter
Sleep 3s
Type "p"
Sleep 2.5s
Type "a"
Sleep 2.5s
Enter
Sleep 2.5s
Type "q"
Sleep 500ms
Type "q"
Sleep 300ms
