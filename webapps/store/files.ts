// ダウンロードの途中のファイルの置き場所
export const DIR = "appdata/store";
export const partPath = (id: string, part: number): string => `${DIR}/${id}.${part}.part`;
export const packagePath = (id: string): string => `${DIR}/${id}.kpkg`;
