# Kingy3

小さいカーネルの試作（32bit、QEMU のみ）

```bash
git submodule update --init
./check.sh            # 確認
./check.sh out.png    # 画面も撮る
```

- カーネルの入口は 10 個（[abi](abi/src/lib.rs)）
- ドライバとファイルサービスはカーネルの外で動く
- TypeScript のアプリ（[hello.ts](apps/hello.ts)）は、i3engine で動く。エンジンのコードは全部のアプリで共有する
- アプリは、渡されたハンドルが指すものだけを使える。ハンドルは取り上げられる

## 未対応

- 64bit、実機、複数コア
- JIT、マウスとキーボード、複数のウィンドウ（描く先の共有メモリが 1 つ）
- メモリと CPU の使用量の上限
- 実行できるデータの防止（Pentium III に NX がない）
- Meltdown の対策（カーネルのメモリを、アプリのページ表にも置いている）
