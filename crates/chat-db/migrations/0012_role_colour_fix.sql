-- 0006 wrote its two standing colours as the wrong decimal numbers, both above 0xFFFFFF. Put the intended ones on the rows
-- that still carry them; any colour somebody has since chosen is left alone.
UPDATE space_roles SET colour = 15158332 WHERE colour = 38023100; -- Admin, 0xE74C3C
UPDATE space_roles SET colour = 3066993 WHERE colour = 49075985;  -- Moderator, 0x2ECC71
