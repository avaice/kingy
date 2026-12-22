// デスクトップのダイアログ。開いている間は、キーもクリックもダイアログだけに届く
export interface Choice { label: string; value: string }
interface Options { title?: string; text: string; icon?: string; field?: string; buttons: Choice[]; default?: number }

declare const kingy: { dialog(options: Options): Promise<{ button: string; text: string }> };

let opened = 0;

export const isDialogOpen = (): boolean => opened > 0;

export async function showDialog(options: Options): Promise<{ button: string; text: string }> {
  opened++;
  try {
    return await kingy.dialog(options);
  } finally {
    opened--;
  }
}
