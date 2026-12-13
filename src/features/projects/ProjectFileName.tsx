/** Preserve the extension in a flex row. The host always receives the original name. */
export default function ProjectFileName({ name }: { name: string }) {
  const suffix = /(?:\.(?:spec|test|d))?\.[^.\s]{1,10}$/iu.exec(name);
  if (!suffix?.index) return <bdi className="project-files-name" dir="ltr">{name}</bdi>;
  return <bdi className="project-files-name project-files-filename" dir="ltr">
    <span>{name.slice(0, suffix.index)}</span><span>{suffix[0]}</span>
  </bdi>;
}
