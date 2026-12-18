# Capture a change on one machine, then bring it onto the other.
Type "on mini"
Enter
Show

Note "# mini changed its git config: capture it and share it"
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

Note "# on laptop: bring in mini's change"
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
