# The view keeps up while an app rewrites its config.
Type "on mini"
Enter
Type "(sleep 6; printf 'theme = catppuccin-mocha\nfont-size = 16\n' > @SANDBOX@/mini/.config/ghostty/config) &"
Enter
Type "clear"
Enter
Show

Type "# leave it open: apps rewrite their settings all the time"
Sleep 600ms
Enter
Type "dotlens"
Enter
Sleep 7s
Type "c"
Sleep 2.5s
Enter
Sleep 2s
Type "q"
Sleep 500ms
Type "q"
Sleep 300ms
