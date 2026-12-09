import { drizzleAdapter } from '@better-auth/drizzle-adapter';
import { eq } from 'drizzle-orm';
import { createDb } from '../../shared/database/client';
import { schema, user } from '../../shared/database/schema';

/** Local-only account provisioning; Google user validation stays unchanged. */
export async function findOrCreateLocalUser(database: D1Database, email: string) {
  const db = createDb(database);
  await db
    .insert(user)
    .values({
      id: crypto.randomUUID(),
      email,
      name: email.split('@')[0]!,
      emailVerified: false,
      createdAt: new Date(),
      updatedAt: new Date(),
    })
    .onConflictDoNothing({ target: user.email });
  return db.select().from(user).where(eq(user.email, email)).get();
}

export function createAuthRepository(database: D1Database) {
  return drizzleAdapter(createDb(database), {
    provider: 'sqlite',
    schema,
    transaction: false,
  });
}
