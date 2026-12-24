// 起動した USB メモリや、つながっていない番号を初期化しようとする（tools/format_check.py が動かす）
declare const kingy: {
  disks(): { path: string }[];
  format(path: string, label: string): string | null;
  writeFile(path: string, data: string): boolean;
};

const paths = ["", "usb0:", "usb1:", "usb1:/", "usb5:", "system"];
kingy.writeFile("guard.txt", JSON.stringify({ disks: kingy.disks(), results: paths.map(path => kingy.format(path, "X")) }));
