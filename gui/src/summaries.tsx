import type { ArchiveDraft, Job, MediaPlan, NewEpisodePlan, Plan, RecordUpdate, SocialDraft } from './api';
import { fileName, formatBytes } from './format';

/** True when the dry run found the work already done. */
export function isSkipped(plan: Plan): boolean {
  switch (plan.action) {
    case 'audio_process': return (plan.plan as MediaPlan).skipped;
    case 'metadata_social': return (plan.plan as SocialDraft).skipped;
    case 'metadata_archive': return (plan.plan as ArchiveDraft).skipped;
    case 'episode_mark_posted': return (plan.plan as RecordUpdate).changes.length === 0;
    default: return false;
  }
}

/** One record edit in words: a field's new value, or a section added. */
function change({ label, from, to }: RecordUpdate['changes'][number]): string {
  if (from === '' && to.includes('\n')) return `Adds the ${label}.`;
  const replaced = from !== '' && !from.startsWith('[') ? `, replacing ${from}` : '';
  return `${label}: ${to}${replaced}`;
}

/** What an action's dry run says it would do, in words. */
export function PlanSummary({ plan }: { plan: Plan }) {
  switch (plan.action) {
    case 'episode_new': {
      const created = plan.plan as NewEpisodePlan;
      return <>
        <p>Creates <span className="path">{created.episode_path}</span> with {created.files.length} {created.files.length === 1 ? 'file' : 'files'}:</p>
        <ul className="plan-files">
          {created.files.map(file => <li key={file.path}><span className="path">{fileName(file.path)}</span> <span className="muted">{formatBytes(file.bytes)}</span></li>)}
        </ul>
      </>;
    }
    case 'metadata_social': {
      const draft = plan.plan as SocialDraft;
      if (draft.skipped) return <p>The record already has a {draft.section} draft, so it is kept.</p>;
      return <>
        {draft.routing && <p className="routing">Model <strong>{draft.routing.model}</strong> <span className="muted">profile {draft.routing.profile}, provider {draft.routing.provider}</span></p>}
        <p>Drafts the {draft.section} post and writes it into the episode record once a draft meets the channel's limits.</p>
        {draft.link_after_post && <p>eps adds <span className="path">{draft.link_after_post}</span> on its own line after the post, so the model never types it.</p>}
        {draft.first_comment && <p>eps writes <span className="path">{draft.first_comment}</span> as the first comment.</p>}
        <details className="disclosure">
          <summary>Prompt</summary>
          <pre className="preview">{draft.content}</pre>
        </details>
      </>;
    }
    case 'metadata_archive': {
      const post = plan.plan as ArchiveDraft;
      if (post.skipped) return <p>The record already has a {post.section} draft, so it is kept.</p>;
      return <>
        <p>Writes this post into the episode record. It is built from the record and the description, without a model.</p>
        <pre className="preview">{post.content}</pre>
      </>;
    }
    case 'episode_mark_posted': {
      const update = plan.plan as RecordUpdate;
      if (update.changes.length === 0) return <p>The record already has this post.</p>;
      return <>
        <p>Updates the episode record:</p>
        <ul className="plan-files">{update.changes.map(item => <li key={`${item.line}:${item.label}`}>{change(item)}</li>)}</ul>
      </>;
    }
    default: {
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
  }
}

/** What a finished job did, from its JSON output. */
export function ResultSummary({ job }: { job: Job }) {
  if (job.result === null || job.result === undefined) return null;
  switch (job.action) {
    case 'episode_new': {
      const created = job.result as NewEpisodePlan;
      return <p>Created <span className="path">{created.base}</span> in in-planning.</p>;
    }
    case 'metadata_social': {
      const draft = job.result as SocialDraft;
      if (draft.skipped) return <p>Kept the {draft.section} draft already in the record.</p>;
      return <>
        <p>Wrote the {draft.section} draft{draft.attempts > 1 && ` on attempt ${draft.attempts}`}.</p>
        {draft.rejected.length > 0 && <details className="disclosure">
          <summary>{draft.rejected.length === 1 ? 'One attempt was rejected' : `${draft.rejected.length} attempts were rejected`}</summary>
          <ul>{draft.rejected.map((reason, index) => <li key={index}>{reason}</li>)}</ul>
        </details>}
      </>;
    }
    case 'metadata_archive': {
      const post = job.result as ArchiveDraft;
      return <p>{post.skipped ? `Kept the ${post.section} draft already in the record.` : `Wrote the ${post.section} draft.`}</p>;
    }
    case 'episode_mark_posted': {
      const update = job.result as RecordUpdate;
      return <p>{update.changes.length === 0 ? 'The record already had this post.' : 'Recorded the post.'}</p>;
    }
    default: {
      const media = job.result as MediaPlan;
      if (media.skipped) return <p>Nothing to do: <span className="path">{media.outputs.map(fileName).join(', ')}</span> already existed.</p>;
      return <p>Wrote <span className="path">{media.outputs.map(fileName).join(', ')}</span>{media.detail && `: ${media.detail}`}.</p>;
    }
  }
}
