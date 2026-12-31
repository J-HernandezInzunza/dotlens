# mini has used Claude Code for a while and doesn't track it: config, a login, caches and history sit
# side by side in one folder.
mini untrack .claude --yes
mini push --yes
put mini .claude/CLAUDE.md '# How I work\n\n- Run the tests before you say it is done.\n'
put mini .claude/keybindings.json '{}\n'
put mini .claude/commands/review.md 'Review this branch.\n'
put mini .claude/.credentials.json '{}\n'
put mini .claude/history.jsonl '{}\n'
put mini .claude/stats-cache.json '{}\n'
put mini .claude/projects/site/session.jsonl '{}\n'
put mini .claude/shell-snapshots/snapshot.sh 'true\n'
