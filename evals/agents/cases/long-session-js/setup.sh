panorama_repo services/invites
mv services/invites/* services/invites/.gitignore . && rm -r services
printf 'node_modules\n' >> .gitignore
for m in typescript vitest wrangler; do echo '{}' | put node_modules/$m/package.json; done
echo '{"test": 170, "lint": 5, "typecheck": 12}' | state slow.json
state during_test.sh <<'F'
printf '\n// TODO: count retries\nexport function left(used: number) {\n  return BUDGET -\n}\n' >> src/network.ts
printf '// half-written\nexport class Budget {\n' > src/budget.ts
F
echo 240 | state ci_seconds
commit_all "Start"
