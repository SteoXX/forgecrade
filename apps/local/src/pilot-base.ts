// Unique root commit created only for the offline pilot. Keep historical
// private repositories and backups on their original base branch.
export const pilotBase = 'c9b654a8df01c7da6187ff3d49b3f9a807c4833f'
export const pilotBranch = 'pilot-base'
export function privateBranch(sha: string) {
  return sha === pilotBase ? pilotBranch : 'main'
}
