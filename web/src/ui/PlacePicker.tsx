import type { Project } from '../api/client';
import { Picker } from './Picker';

/** The value for the person's own space, which has no project ID. */
export const OWN_SPACE = 'space';

/** Narrows a list of every place to one: a project, or the person's own space where `space` names it. */
export function PlacePicker({
  value,
  onChange,
  projects,
  space,
}: {
  value: string | undefined;
  onChange: (place: string | undefined) => void;
  projects: Project[];
  space?: string;
}) {
  return (
    <Picker
      variant="pill"
      label="Show"
      value={value ?? ''}
      onChange={(v) => onChange(v || undefined)}
      options={[
        { value: '', label: space ? 'Everywhere' : 'All projects' },
        ...(space ? [{ value: OWN_SPACE, label: space }] : []),
        ...projects.map((p) => ({ value: p.id, label: p.name, group: 'Projects' })),
      ]}
    />
  );
}
