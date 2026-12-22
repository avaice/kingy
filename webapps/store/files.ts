// ダウンロードの途中のファイルの置き場所
export const DIR = "appdata/store";
// run: インストールごとの名前（始めた時刻と乱数）。同時に開いたほかのストアのファイルと混ざらないようにする
export const newRun = (): string => `${Date.now()}-${crypto.randomUUID().slice(0, 8)}`;
export const validRun = (run: string): boolean => /^\d+-[0-9a-f]{8}$/.test(run);
export const partPath = (id: string, run: string, part: number): string => `${DIR}/${id}.${run}.${part}.part`;
export const packagePath = (id: string, run: string): string => `${DIR}/${id}.${run}.kpkg`;

// 途中のファイルなら、そのインストールの run。ほかのファイルは null
export const runOf = (name: string): string | null => /^[^.]+\.(\d+-[0-9a-f]{8})\.(\d+\.part|kpkg)$/.exec(name)?.[1] ?? null;
