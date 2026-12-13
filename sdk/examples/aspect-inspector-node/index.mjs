import fs from 'node:fs';

const sdkUrl = fs.existsSync(new URL('./miaopic-sdk.mjs', import.meta.url))
  ? './miaopic-sdk.mjs'
  : '../../node/miaopic-sdk.mjs';
const { ActionOutcome, MetaEntry, MiaoPlugin } = await import(sdkUrl);

const plugin = new MiaoPlugin();

plugin.action('inspect-palette', async (ctx) => {
  if (ctx.assetIds.length === 0) {
    return ActionOutcome.info('请先选择至少一张图片');
  }

  const assets = await ctx.host.getAssetDetails(ctx.assetIds);
  let done = 0;

  for (let i = 0; i < assets.length; i++) {
    const asset = assets[i];
    ctx.host.reportProgress(`分析配色 ${i + 1}/${assets.length}`, ((i + 1) * 100) / assets.length);

    let palettes = Array.isArray(asset.palettes) ? asset.palettes : [];
    if (palettes.length === 0 && !asset.isOffline) {
      try {
        palettes = await ctx.host.mediaExtractColors({ assetId: asset.id });
      } catch {
        palettes = [];
      }
    }

    const entries = [];
    if (palettes.length > 0) {
      entries.push(MetaEntry.text('palette.primary', palettes[0].hex));
      const top3 = palettes
        .slice(0, 3)
        .map((c) => `${c.hex} (${Math.round((c.ratio || 0) * 100)}%)`)
        .join(' · ');
      entries.push(MetaEntry.text('palette.summary', top3));
    }
    const pixels = (asset.naturalWidth || 0) * (asset.naturalHeight || 0);
    if (pixels > 0 && asset.fileSize > 0) {
      const bpp = Number((asset.fileSize / pixels).toFixed(3));
      entries.push(MetaEntry.number('file.density', bpp, `${bpp} B/px`));
    }

    if (entries.length > 0) {
      await ctx.host.setAssetMeta(asset.id, entries);
      done += 1;
    }
  }

  return ActionOutcome.ok(`已完成 ${done}/${assets.length} 张素材的色彩与密度摘要`, {
    processed: done,
  }).refreshInspector();
});

await plugin.run();
