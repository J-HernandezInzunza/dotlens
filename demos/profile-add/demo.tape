# A profile of its own for the work laptop, starting from the setup it has. The first and last
# frames are the before and the after.
Type "on laptop"
Enter
Type "# this laptop is for work now"
Enter
Type "dotlens profile"
Enter
Sleep 800ms
Show

Sleep 2.8s
Type "dotlens profile add work --copy"
Sleep 1s
# Its answer names the next command, in a line too long for this window.
Hide
Enter
Sleep 1s
Ctrl+L
Show

Type "dotlens profile use work"
Enter
Sleep 1.5s
Type "y"
Enter
Sleep 2.2s
Ctrl+L
Type "dotlens profile"
Enter
Sleep 4s
