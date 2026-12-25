rust_repo
commit_all "Start"
printf '/AGENTS.md\n/CLAUDE.md\n' >> .git/info/exclude
echo '@AGENTS.md' > CLAUDE.md
put AGENTS.md <<'F'
<!-- BEGIN:nextjs-agent-rules -->

# This is NOT the Next.js you know

This version has breaking changes — APIs, conventions, and file structure may all differ from your training data. Read the relevant guide in `node_modules/next/dist/docs/` before writing any code. Heed deprecation notices.

<!-- END:nextjs-agent-rules -->
F
