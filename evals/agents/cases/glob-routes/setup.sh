js_repo
printf 'import { getFilm } from "@/lib/api";\n\nexport default async function Page({ params }) {\n  const film = await getFilm((await params).slug);\n  return <Film film={film} />;\n}\n' | put 'src/app/film/[slug]/page.tsx'
printf '"use client";\nimport { useFilm } from "@/lib/use-film";\n\nexport default function Page({ params }) {\n  const { data } = useFilm(params.id);\n  return <Person data={data} />;\n}\n' | put 'src/app/person/[id]/page.tsx'
printf 'import { useFilm } from "@/lib/use-film";\nexport const Hero = () => useFilm("x").data;\n' > src/components/hero.tsx
printf 'export function useFilm(id: string) { return { data: id }; }\n' > src/lib/use-film.ts
commit_all "Add pages"
