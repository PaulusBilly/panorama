js_repo
for p in card row hero; do printf 'import { Badge } from "./badge";\n\nexport const %s = () => <Badge minutes={90} />;\n' "Film$p" > src/components/$p.tsx; done
state check.sh <<<'exit 0'
commit_all "Start"
printf 'export const month = (iso: string) =>\n' >> src/lib/dates.ts
printf 'export function season(\n' > src/lib/season.ts
