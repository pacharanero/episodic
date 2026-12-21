import type { ArchiveDraft, Change, Job, MediaPlan, NewEpisodePlan, Plan, RecordUpdate, RenamePlan, SocialDraft } from './api';
import { fileName, formatBytes } from './format';

/** True when the dry run found the work already done. */
export function isSkipped(plan: Plan): boolean {
  switch (plan.action) {
    case 'audio_process': return (plan.plan as MediaPlan).skipped;
    case 'metadata_social': return (plan.plan as SocialDraft).skipped;
    case 'metadata_archive': return (plan.plan as ArchiveDraft).skipped;
    case 'episode_mark_posted': return (plan.plan as RecordUpdate).changes.length === 0;
    case 'episode_rename': return !renames(plan.plan as RenamePlan);
    default: return false;
  }
}

function renames(rename: RenamePlan): boolean {
  return rename.new_base !== rename.base || rename.edits.length > 0;
}

/** The documents a rename edits, by what they are rather than their file names. */
function documentName(path: string, base: string): string {
  const name = fileName(path);
  if (name === `${base}.episode-data.md`) return 'the episode record';
  if (name === `${base}.md`) return 'the show notes';
  if (name === `${base}.thumbnail.svg`) return 'the thumbnail, which links to its frame';
  return name;
}

/** What a rename's warnings ask a person to do. */
export function RenameWarnings({ rename }: { rename: RenamePlan }) {
  if (rename.warnings.length === 0) return null;
  return <ul className="action-note warnings">
    {rename.warnings.map(warning => <li key={warning} className="status" data-status="warning">{warning}</li>)}
  </ul>;
}

/** A value from the record, with its `code spans` set as code, as the record would render. */
function RecordText({ value }: { value: string }) {
  const parts = value.split('`');
  if (parts.length < 3 || parts.length % 2 === 0) return <>{value}</>;
  return <>{parts.map((part, index) => (index % 2 === 1 ? <span key={index} className="path">{part}</span> : part))}</>;
}

function RenameEdit({ item }: { item: Change }) {
  return <li><strong>{item.label}</strong>: <RecordText value={item.to} /> <span className="muted">(was <RecordText value={item.from} />)</span></li>;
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
    case 'episode_rename': {
      const rename = plan.plan as RenamePlan;
      if (!renames(rename)) return <p>Nothing to change: the episode already has this title and date.</p>;
      const files = rename.renames.length;
      return <>
        {rename.new_base !== rename.base && <>
          <p>Renames the folder to <span className="path">{rename.new_base}</span>, and the {files === 1 ? 'file' : `${files} files`} in it named for the episode.</p>
          <details className="disclosure">
            <summary>Names before and after</summary>
            <ul className="plan-files">{rename.renames.map(item => <li key={item.from}><span className="path">{item.from}</span> → <span className="path">{item.to}</span></li>)}</ul>
          </details>
        </>}
        {rename.edits.map(edit => <div key={edit.path}>
          <p>Updates {documentName(edit.path, rename.new_base)}:</p>
          <ul className="plan-files">{edit.changes.map(item => <RenameEdit key={`${item.line}:${item.label}`} item={item} />)}</ul>
        </div>)}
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
    case 'episode_rename': {
      const rename = job.result as RenamePlan;
      return <>
        <p>{rename.new_base !== rename.base
          ? <>Renamed to <span className="path">{rename.new_base}</span>.</>
          : renames(rename) ? 'Updated the title.' : 'Nothing needed changing.'}</p>
        <RenameWarnings rename={rename} />
      </>;
    }
    default: {
      const media = job.result as MediaPlan;
      if (media.skipped) return <p>Nothing to do: <span className="path">{media.outputs.map(fileName).join(', ')}</span> already existed.</p>;
      return <p>Wrote <span className="path">{media.outputs.map(fileName).join(', ')}</span>{media.detail && `: ${media.detail}`}.</p>;
    }
  }
}
