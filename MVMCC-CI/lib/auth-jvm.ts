/** JVM flags that point Minecraft authlib at mock-services (discovery document URL). */
export function discoveryJvm(discoveryUrl: string): string[] {
  return [`-Dminecraft.api.discovery.host=${discoveryUrl}`];
}
/**
 * JVM flags for Velocity. Velocity does not use authlib discovery: it calls the
 * session server's hasJoined URL directly, read from `mojang.sessionserver`
 * (Velocity appends `?username=...&serverId=...`). Without this it asks real Mojang,
 * which has never seen the mock join, and every login fails.
 */
export function velocityJvm(origin: string): string[] {
  return [`-Dmojang.sessionserver=${origin}/session/verify`];
}
