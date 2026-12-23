export interface ConflictingExtension {
  readonly id: string;
  readonly label: string;
}

export const CONFLICTING_JAVA_EXTENSIONS: readonly ConflictingExtension[] = [
  { id: "redhat.java", label: "Language Support for Java (Red Hat / jdtls)" },
  { id: "oracle.oracle-java", label: "Java (Oracle)" },
  { id: "asf.apache-netbeans-java", label: "Apache NetBeans Language Server" },
  { id: "georgewfraser.vscode-javac", label: "Java Language Support (javac)" },
];

export function findConflictingExtensions(
  installedIds: readonly string[],
): ConflictingExtension[] {
  const installed = new Set(installedIds.map((id) => id.toLowerCase()));
  return CONFLICTING_JAVA_EXTENSIONS.filter((ext) =>
    installed.has(ext.id.toLowerCase()),
  );
}

export function formatConflictMessage(
  conflicts: readonly ConflictingExtension[],
): string {
  const names = conflicts.map((c) => `${c.label} (${c.id})`).join(", ");
  return `Another Java language server extension is active (${names}). Running multiple Java language servers at once can cause duplicate diagnostics and completions.`;
}
