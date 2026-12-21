/**
 * Which runs of a message hold something to tap (a link, a file's name, a teammate's @handle). The iPhone's selectable
 * text field ignores a press on the text inside it, so those runs are drawn as ordinary selectable Text.
 */
export function holdsPress(node: unknown): boolean {
  if (Array.isArray(node)) return node.some(holdsPress);
  if (!node || typeof node !== 'object') return false;
  const props = (node as {props?: {onPress?: unknown; onOpen?: unknown; children?: unknown}}).props;
  return !!props && (!!props.onPress || !!props.onOpen || holdsPress(props.children));
}

export type ProseRun<T> = {nodes: (T | string)[]; press: boolean; afterHeading: boolean};

/**
 * The drawn blocks of a stretch of prose, joined into as few texts as can be: with `split`, neighbours that are alike
 * in holding something to tap share one, so a link costs selection across blocks only where it stands. A blank line
 * parts two blocks, and none follows a heading.
 */
export function proseRuns<T>(blocks: {nodes: T[]; heading: boolean}[], split: boolean): ProseRun<T>[] {
  const runs: ProseRun<T>[] = [];
  blocks.forEach((block, index) => {
    const press = split && holdsPress(block.nodes);
    const afterHeading = index > 0 && blocks[index - 1].heading;
    let run = runs[runs.length - 1];
    if (run && run.press === press) run.nodes.push(afterHeading ? '\n' : '\n\n');
    else runs.push(run = {nodes: [], press, afterHeading});
    for (const node of block.nodes) run.nodes.push(node);
  });
  return runs;
}
