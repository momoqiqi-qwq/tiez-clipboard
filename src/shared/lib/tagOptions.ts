import { SMART_TAGS } from "./smartTags";

const SMART_TAG_SET = new Set<string>(SMART_TAGS);

/**
 * Tag chips for the filter strip: shape tags (长文本 / AI提示词 / 文件夹地址 / emoji) first,
 * then the rest in the order the store returned them, duplicates removed.
 *
 * The pinned block follows SMART_TAGS itself rather than the store's count
 * ranking, so the same three chips sit under the same three pixels on every
 * machine instead of reshuffling as counts drift.
 */
export const tagFilterOptions = (tags: readonly string[]) => {
  const unique = Array.from(new Set(tags.filter(tag => tag.trim().length > 0)));
  return [
    ...SMART_TAGS.filter(tag => unique.includes(tag)),
    ...unique.filter(tag => !SMART_TAG_SET.has(tag)),
  ];
};
