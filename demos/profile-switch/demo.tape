# One laptop, two complete setups: switch it, apply in the full-screen view, and git has the other
# email. The first and last frames are the before and the after.
Type "on laptop"
Enter
Type "# on the personal profile"
Enter
Type "git config user.email"
Enter
Sleep 500ms
Show

Sleep 3s
Type "dotlens profile use work"
Sleep 500ms
Enter
Sleep 4.5s
Type "y"
Sleep 1s
# What it prints next is the list the full-screen view is about to show.
Hide
Enter
Sleep 1s
Ctrl+L
Show

Note "# now put work's files here: A chooses all, a applies"
Type "dotlens"
Sleep 400ms
Enter
Sleep 5.5s
Type "A"
Sleep 1.8s
Type "a"
Sleep 4s
Enter
Sleep 2.8s
Hide
Type "qq"
Sleep 500ms
Ctrl+L
Show

Sleep 300ms
Type@15ms "# on the work profile (was sam@example.com)"
Enter
Type "git config user.email"
Sleep 400ms
Enter
Sleep 4.5s
