/**
 * Async concurrency utilities for bounded parallel Dagger fan-outs.
 */

/**
 * Maps `items` with at most `concurrency` in-flight promises, preserving input order.
 */
export async function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  fn: (item: T, index: number) => Promise<R>,
): Promise<R[]> {
  const results = new Array<R>(items.length)
  let next = 0
  const workers = Array.from(
    { length: Math.min(Math.max(1, concurrency), items.length) },
    async () => {
      while (next < items.length) {
        const idx = next++
        const item = items[idx]
        if (item !== undefined) {
          results[idx] = await fn(item, idx)
        }
      }
    },
  )
  await Promise.all(workers)
  return results
}
