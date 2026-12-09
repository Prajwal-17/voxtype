import { z } from 'zod';

export const localEmailSignInSchema = z.strictObject({
  email: z.string().trim().toLowerCase().pipe(z.email().max(254)),
});

export const desktopAuthQuerySchema = z.object({
  port: z.coerce.number().int().min(1024).max(65_535),
  state: z.uuid(),
});

export const desktopAuthCallbackQuerySchema = desktopAuthQuerySchema.extend({
  error: z.string().max(128).optional(),
});

export const mobileAuthQuerySchema = z.object({
  state: z.uuid(),
  variant: z.enum(['production', 'development']).default('production'),
});
export const mobileAuthCallbackQuerySchema = mobileAuthQuerySchema.extend({
  error: z.string().max(128).optional(),
});
