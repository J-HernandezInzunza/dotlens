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

Sleep 2.2s
Type "dotlens profile use work"
Enter
Sleep 2.2s
Type "y"
Sleep 700ms
# What it prints next is the list the full-screen view is about to show.
Hide
Enter
Sleep 1s
Ctrl+L
Show

Type "dotlens"
Enter
Sleep 4.5s
Type "A"
Sleep 800ms
Type "a"
Sleep 2s
Enter
Sleep 1.5s
Hide
Type "qq"
Sleep 500ms
Ctrl+L
Show

Type@15ms "# on the work profile"
Enter
Type "git config user.email"
Enter
Sleep 4s
