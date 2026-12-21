export const SKILLS = "appdata/chat/skills";

interface Files {
  readDir(path: string): { name: string; dir: boolean }[] | null;
  readFile(path: string): string | null;
}

export interface Skill { name: string; description: string; body: string }

export function parseSkill(source: string): Skill | null {
  const lines = source.replace(/^\uFEFF/, "").replace(/\r\n/g, "\n").split("\n");
  if (lines[0] !== "---") return null;
  const end = lines.indexOf("---", 1);
  if (end < 0) return null;
  const body = lines.slice(end + 1).join("\n").trim();
  let name = "";
  let description = "";
  // フロントマターの文字列と、インデントされた複数行の説明を読む
  for (let i = 1; i < end; i++) {
    const match = /^(name|description):\s*(.*)$/.exec(lines[i]);
    if (!match) continue;
    let value = match[2].trim();
    if (/^[>|][-+]?$/.test(value)) {
      const parts: string[] = [];
      while (i + 1 < end && /^\s/.test(lines[i + 1])) parts.push(lines[++i].trim());
      value = parts.join(" ");
    } else if (value.length >= 2 && (value[0] === '"' || value[0] === "'") && value.endsWith(value[0])) {
      value = value.slice(1, -1).trim();
    }
    if (match[1] === "name") name = value;
    else description = value;
  }
  if (!name || name.length > 64 || /[\\/\s]/.test(name) || !description || !body) return null;
  return { name, description: description.slice(0, 1024), body };
}

export function readSkills(files: Files): Skill[] {
  const skills: Skill[] = [];
  for (const entry of files.readDir(SKILLS) ?? []) {
    if (!entry.dir || entry.name === "." || entry.name === ".." || /[\\/]/.test(entry.name)) continue;
    const source = files.readFile(`${SKILLS}/${entry.name}/SKILL.md`);
    if (!source) continue;
    const skill = parseSkill(source);
    if (skill && !skills.some(s => s.name === skill.name)) skills.push(skill);
  }
  return skills;
}

export function catalog(skills: Skill[]): string {
  return JSON.stringify(skills.map(s => ({ name: s.name, description: s.description })));
}
