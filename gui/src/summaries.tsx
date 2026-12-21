import type { Job, MediaPlan, NewEpisodePlan, Plan } from './api';
import { fileName, formatBytes } from './format';

/** True when the dry run found the work already done. */
export function isSkipped(plan: Plan): boolean {
  return plan.action === 'audio_process' && (plan.plan as MediaPlan).skipped;
}

/** What an action's dry run says it would do, in words. */
export function PlanSummary({ plan }: { plan: Plan }) {
  if (plan.action === 'episode_new') {
    const created = plan.plan as NewEpisodePlan;
    return <>
      <p>Creates <span className="path">{created.episode_path}</span> with {created.files.length} {created.files.length === 1 ? 'file' : 'files'}:</p>
      <ul className="plan-files">
        {created.files.map(file => <li key={file.path}><span className="path">{fileName(file.path)}</span> <span className="muted">{formatBytes(file.bytes)}</span></li>)}
      </ul>
    </>;
  }
  const media = plan.plan as MediaPlan;
  if (media.skipped) {
    return <p>Nothing to do: <span className="path">{media.outputs.map(fileName).join(', ')}</span> already exists and reads as media.</p>;
  }
  return <>
    <p>Writes <span className="path">{media.outputs.map(fileName).join(', ')}</span> from <span className="path">{fileName(media.input)}</span>{media.detail && `, by ${media.detail}`}.</p>
    <details className="disclosure">
      <summary>FFmpeg commands</summary>
      <pre className="preview">{media.commands.join('\n\n')}</pre>
    </details>
  </>;
}

/** What a finished job did, from its JSON output. */
export function ResultSummary({ job }: { job: Job }) {
  if (job.result === null || job.result === undefined) return null;
  if (job.action === 'episode_new') {
    const created = job.result as NewEpisodePlan;
    return <p>Created <span className="path">{created.base}</span> in in-planning.</p>;
  }
  const media = job.result as MediaPlan;
  if (media.skipped) return <p>Nothing to do: <span className="path">{media.outputs.map(fileName).join(', ')}</span> already existed.</p>;
  return <p>Wrote <span className="path">{media.outputs.map(fileName).join(', ')}</span>{media.detail && `: ${media.detail}`}.</p>;
}
