// Generates the Retina 2x (1024x640 @ 144 DPI -> 512x320 pt) background image
// for the macOS Phencord Installer DMG.
//
// Build & run:
//   clang -fobjc-arc -framework AppKit -framework CoreGraphics -framework ImageIO \
//         -framework UniformTypeIdentifiers scripts/gen-dmg-background.m -o /tmp/gen-dmg-bg && \
//   /tmp/gen-dmg-bg assets/phencord.png assets/dmg-background.png

#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <math.h>
#import <stdio.h>

static CGColorRef rgba(CGColorSpaceRef cs, CGFloat r, CGFloat g, CGFloat b, CGFloat a) {
    CGFloat comps[4] = { r / 255.0, g / 255.0, b / 255.0, a };
    return CGColorCreate(cs, comps);
}

static void drawRadialGlow(CGContextRef ctx, CGColorSpaceRef cs, CGPoint center, CGFloat radius,
                           CGColorRef inner, CGColorRef outer) {
    NSArray *colors = @[ (__bridge id)inner, (__bridge id)outer ];
    CGFloat locs[2] = { 0.0, 1.0 };
    CGGradientRef grad = CGGradientCreateWithColors(cs, (__bridge CFArrayRef)colors, locs);
    if (!grad) return;
    CGContextSaveGState(ctx);
    CGContextDrawRadialGradient(ctx, grad, center, 0, center, radius, 0);
    CGContextRestoreGState(ctx);
    CGGradientRelease(grad);
}

static void drawPill(CGContextRef ctx, CGColorSpaceRef cs, CGRect rect, CGColorRef startC, CGColorRef endC) {
    CGFloat r = rect.size.height / 2.0;
    CGPathRef path = CGPathCreateWithRoundedRect(rect, r, r, NULL);

    CGContextSaveGState(ctx);
    CGColorRef shadowC = rgba(cs, 0, 0, 0, 0.34);
    CGContextSetShadowWithColor(ctx, CGSizeMake(0, -1.5), 6.0, shadowC);
    CGContextAddPath(ctx, path);
    CGContextSetFillColorWithColor(ctx, startC);
    CGContextFillPath(ctx);
    CGColorRelease(shadowC);
    CGContextRestoreGState(ctx);

    CGContextSaveGState(ctx);
    CGContextAddPath(ctx, path);
    CGContextClip(ctx);
    NSArray *colors = @[ (__bridge id)startC, (__bridge id)endC ];
    CGFloat locs[2] = { 0.0, 1.0 };
    CGGradientRef grad = CGGradientCreateWithColors(cs, (__bridge CFArrayRef)colors, locs);
    if (grad) {
        CGContextDrawLinearGradient(
            ctx, grad,
            CGPointMake(CGRectGetMinX(rect), CGRectGetMidY(rect)),
            CGPointMake(CGRectGetMaxX(rect), CGRectGetMidY(rect)),
            0
        );
        CGGradientRelease(grad);
    }
    CGContextRestoreGState(ctx);
    CGPathRelease(path);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc < 3) {
            fprintf(stderr, "Usage: %s <icon.png> <output.png>\n", argv[0]);
            return 1;
        }
        NSString *iconPath = [NSString stringWithUTF8String:argv[1]];
        NSString *outPath  = [NSString stringWithUTF8String:argv[2]];

        const CGFloat widthPt = 512.0;
        const CGFloat heightPt = 320.0;
        const CGFloat scale = 2.0;
        const size_t widthPx = (size_t)(widthPt * scale);
        const size_t heightPx = (size_t)(heightPt * scale);

        CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGContextRef ctx = CGBitmapContextCreate(
            NULL, widthPx, heightPx, 8, widthPx * 4, cs,
            (uint32_t)kCGImageAlphaPremultipliedLast
        );
        if (!ctx) {
            fprintf(stderr, "Failed to create CGBitmapContext\n");
            return 1;
        }

        // Top-left coordinate system in logical points (512 x 320)
        CGContextTranslateCTM(ctx, 0, (CGFloat)heightPx);
        CGContextScaleCTM(ctx, scale, -scale);
        CGContextSetAllowsAntialiasing(ctx, true);
        CGContextSetShouldAntialias(ctx, true);
        CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);

        // 1. Dark matte slate base (#1e1f22)
        CGColorRef bg = rgba(cs, 30, 31, 34, 1.0);
        CGContextSetFillColorWithColor(ctx, bg);
        CGContextFillRect(ctx, CGRectMake(0, 0, widthPt, heightPt));
        CGColorRelease(bg);

        // 2. Subtle dotted circle texture matching Vencord Installer DMG
        const CGFloat dotSpacing = 13.5;
        const CGFloat dotRadius = 4.55;
        for (CGFloat y = 6.0; y < heightPt + dotSpacing; y += dotSpacing) {
            for (CGFloat x = 6.0; x < widthPt + dotSpacing; x += dotSpacing) {
                CGFloat nx = x / widthPt;
                CGFloat ny = y / heightPt;
                CGFloat fade = 1.15 - (nx * 0.55 + ny * 0.55);
                if (fade < 0.0) fade = 0.0;
                if (fade > 1.0) fade = 1.0;
                CGFloat alpha = 0.036 * fade;
                if (alpha > 0.002) {
                    CGColorRef dotC = rgba(cs, 255, 255, 255, alpha);
                    CGContextSetFillColorWithColor(ctx, dotC);
                    CGContextFillEllipseInRect(ctx, CGRectMake(x - dotRadius, y - dotRadius, dotRadius * 2.0, dotRadius * 2.0));
                    CGColorRelease(dotC);
                }
            }
        }

        // 3. Soft ambient phoenix & applications glows
        CGColorRef g1a = rgba(cs, 255, 138, 76, 0.055), g1b = rgba(cs, 255, 138, 76, 0.0);
        drawRadialGlow(ctx, cs, CGPointMake(160, 155), 130, g1a, g1b);
        CGColorRelease(g1a); CGColorRelease(g1b);

        CGColorRef g2a = rgba(cs, 115, 194, 235, 0.045), g2b = rgba(cs, 115, 194, 235, 0.0);
        drawRadialGlow(ctx, cs, CGPointMake(350, 155), 120, g2a, g2b);
        CGColorRelease(g2a); CGColorRelease(g2b);

        // 4. Top-left Phencord lockup: Phoenix badge + bold rounded wordmark
        NSURL *iconURL = [NSURL fileURLWithPath:iconPath];
        CGImageSourceRef src = CGImageSourceCreateWithURL((__bridge CFURLRef)iconURL, NULL);
        if (src) {
            CGImageRef iconImg = CGImageSourceCreateImageAtIndex(src, 0, NULL);
            if (iconImg) {
                CGRect badgeRect = CGRectMake(22, 20, 42, 42);
                CGContextSaveGState(ctx);
                CGColorRef sh = rgba(cs, 0, 0, 0, 0.45);
                CGContextSetShadowWithColor(ctx, CGSizeMake(0, -2), 8.0, sh);
                CGContextTranslateCTM(ctx, 0, CGRectGetMinY(badgeRect) + CGRectGetMaxY(badgeRect));
                CGContextScaleCTM(ctx, 1.0, -1.0);
                CGContextDrawImage(ctx, badgeRect, iconImg);
                CGColorRelease(sh);
                CGContextRestoreGState(ctx);
                CGImageRelease(iconImg);
            }
            CFRelease(src);
        }

        NSGraphicsContext *nsCtx = [NSGraphicsContext graphicsContextWithCGContext:ctx flipped:YES];
        [NSGraphicsContext saveGraphicsState];
        [NSGraphicsContext setCurrentContext:nsCtx];

        NSFont *baseTitleFont = [NSFont systemFontOfSize:24.0 weight:NSFontWeightHeavy];
        NSFontDescriptor *roundedDesc = [baseTitleFont.fontDescriptor fontDescriptorWithDesign:NSFontDescriptorSystemDesignRounded];
        NSFont *titleFont = roundedDesc ? [NSFont fontWithDescriptor:roundedDesc size:24.0] : baseTitleFont;
        NSDictionary *titleAttrs = @{
            NSFontAttributeName: titleFont,
            NSForegroundColorAttributeName: [NSColor colorWithSRGBRed:0.96 green:0.97 blue:0.98 alpha:1.0],
            NSKernAttributeName: @(-0.4),
        };
        NSAttributedString *titleStr = [[NSAttributedString alloc] initWithString:@"Phencord" attributes:titleAttrs];
        NSSize titleSz = titleStr.size;
        [titleStr drawAtPoint:NSMakePoint(73.0, 41.0 - titleSz.height * 0.5)];

        NSFont *badgeFont = [NSFont systemFontOfSize:10.5 weight:NSFontWeightBold];
        NSAttributedString *badgeText = [[NSAttributedString alloc] initWithString:@"INSTALLER" attributes:@{
            NSFontAttributeName: badgeFont,
            NSForegroundColorAttributeName: [NSColor colorWithSRGBRed:1.0 green:0.65 blue:0.42 alpha:0.96],
            NSKernAttributeName: @(0.9),
        }];
        NSSize badgeSz = badgeText.size;
        NSRect tagRect = NSMakeRect(73.0 + titleSz.width + 9.0, 41.0 - 9.0, badgeSz.width + 14.0, 18.0);
        NSBezierPath *tagPath = [NSBezierPath bezierPathWithRoundedRect:tagRect xRadius:9.0 yRadius:9.0];
        [[NSColor colorWithSRGBRed:1.0 green:0.56 blue:0.30 alpha:0.15] setFill];
        [tagPath fill];
        [[NSColor colorWithSRGBRed:1.0 green:0.60 blue:0.36 alpha:0.34] setStroke];
        tagPath.lineWidth = 1.0;
        [tagPath stroke];
        [badgeText drawAtPoint:NSMakePoint(
            tagRect.origin.x + 7.0,
            tagRect.origin.y + (tagRect.size.height - badgeSz.height) / 2.0 - 0.5
        )];

        [NSGraphicsContext restoreGraphicsState];

        // 5. Center smooth S-wave gradient arrow (Phoenix orange -> coral -> violet -> sky blue)
        {
            const CGFloat arrowMinX = 219.0;
            const CGFloat arrowMaxX = 289.0;
            const CGFloat arrowCy = 158.0;

            // Single clean S-wave matching Vencord Installer DMG silhouette
            CGMutablePathRef wave = CGPathCreateMutable();
            CGPathMoveToPoint(wave, NULL, 222.0, arrowCy + 2.0);
            CGPathAddCurveToPoint(
                wave, NULL,
                235.0, arrowCy + 14.0,
                247.0, arrowCy - 14.0,
                270.0, arrowCy
            );

            CGPathRef strokedWave = CGPathCreateCopyByStrokingPath(
                wave, NULL, 6.2, kCGLineCapRound, kCGLineJoinRound, 4.0
            );

            // Solid rounded triangle arrowhead (separate clip passes so paths never self-cancel!)
            CGMutablePathRef head = CGPathCreateMutable();
            CGPoint p1 = CGPointMake(267.0, arrowCy - 11.2);
            CGPoint p2 = CGPointMake(286.5, arrowCy + 0.0);
            CGPoint p3 = CGPointMake(267.0, arrowCy + 11.2);
            CGPathMoveToPoint(head, NULL, p1.x, arrowCy);
            CGPathAddArcToPoint(head, NULL, p1.x, p1.y, p2.x, p2.y, 3.0);
            CGPathAddArcToPoint(head, NULL, p2.x, p2.y, p3.x, p3.y, 3.0);
            CGPathAddArcToPoint(head, NULL, p3.x, p3.y, p1.x, p1.y, 3.0);
            CGPathCloseSubpath(head);

            CGColorRef c1 = rgba(cs, 255, 152, 84, 1.0);
            CGColorRef c2 = rgba(cs, 236, 114, 146, 1.0);
            CGColorRef c3 = rgba(cs, 162, 124, 240, 1.0);
            CGColorRef c4 = rgba(cs, 115, 194, 235, 1.0);
            NSArray *arrowColors = @[ (__bridge id)c1, (__bridge id)c2, (__bridge id)c3, (__bridge id)c4 ];
            CGFloat arrowLocs[4] = { 0.0, 0.34, 0.66, 1.0 };
            CGGradientRef grad = CGGradientCreateWithColors(cs, (__bridge CFArrayRef)arrowColors, arrowLocs);

            // Render arrow into a transparency layer with unified drop shadow so shaft + head blend seamlessly
            CGContextSaveGState(ctx);
            CGColorRef ash = rgba(cs, 0, 0, 0, 0.36);
            CGContextSetShadowWithColor(ctx, CGSizeMake(0, -2.0), 6.0, ash);
            CGContextBeginTransparencyLayer(ctx, NULL);

            if (grad) {
                CGContextSaveGState(ctx);
                CGContextAddPath(ctx, strokedWave);
                CGContextClip(ctx);
                CGContextDrawLinearGradient(
                    ctx, grad,
                    CGPointMake(arrowMinX, arrowCy),
                    CGPointMake(arrowMaxX, arrowCy),
                    kCGGradientDrawsBeforeStartLocation | kCGGradientDrawsAfterEndLocation
                );
                CGContextRestoreGState(ctx);

                CGContextSaveGState(ctx);
                CGContextAddPath(ctx, head);
                CGContextClip(ctx);
                CGContextDrawLinearGradient(
                    ctx, grad,
                    CGPointMake(arrowMinX, arrowCy),
                    CGPointMake(arrowMaxX, arrowCy),
                    kCGGradientDrawsBeforeStartLocation | kCGGradientDrawsAfterEndLocation
                );
                CGContextRestoreGState(ctx);
                CGGradientRelease(grad);
            }

            CGContextEndTransparencyLayer(ctx);
            CGColorRelease(ash);
            CGContextRestoreGState(ctx);

            CGColorRelease(c1); CGColorRelease(c2); CGColorRelease(c3); CGColorRelease(c4);
            CGPathRelease(wave);
            CGPathRelease(strokedWave);
            CGPathRelease(head);
        }

        // 6. Measure Finder's exact 16pt label widths for the two rounded pills
        NSFont *labelFont = [NSFont systemFontOfSize:16.0 weight:NSFontWeightRegular];
        CGFloat appLabelW  = [@"Phencord Installer" sizeWithAttributes:@{ NSFontAttributeName: labelFont }].width;
        CGFloat appsLabelW = [@"Applications" sizeWithAttributes:@{ NSFontAttributeName: labelFont }].width;

        const CGFloat pillY = 211.0;
        const CGFloat pillH = 28.0;

        const CGFloat leftCx = 160.0;
        const CGFloat leftW  = fmax(182.0, ceil(appLabelW) + 38.0);
        CGRect leftRect = CGRectMake(leftCx - leftW * 0.5, pillY, leftW, pillH);

        const CGFloat rightCx = 350.0;
        const CGFloat rightW  = fmax(118.0, ceil(appsLabelW) + 32.0);
        CGRect rightRect = CGRectMake(rightCx - rightW * 0.5, pillY, rightW, pillH);

        CGColorRef lp1 = rgba(cs, 255, 162, 92, 1.0);
        CGColorRef lp2 = rgba(cs, 242, 122, 138, 1.0);
        drawPill(ctx, cs, leftRect, lp1, lp2);
        CGColorRelease(lp1); CGColorRelease(lp2);

        CGColorRef rp1 = rgba(cs, 120, 198, 238, 1.0);
        CGColorRef rp2 = rgba(cs, 108, 186, 232, 1.0);
        drawPill(ctx, cs, rightRect, rp1, rp2);
        CGColorRelease(rp1); CGColorRelease(rp2);

        // 7. Save PNG with explicit 144 DPI metadata so Finder renders 1024x640 at 512x320 pt Retina
        CGImageRef img = CGBitmapContextCreateImage(ctx);
        NSURL *outURL = [NSURL fileURLWithPath:outPath];
        CGImageDestinationRef dest = CGImageDestinationCreateWithURL(
            (__bridge CFURLRef)outURL, (__bridge CFStringRef)UTTypePNG.identifier, 1, NULL
        );
        if (!dest) {
            fprintf(stderr, "Failed to create PNG destination\n");
            return 1;
        }
        NSDictionary *props = @{
            (__bridge NSString *)kCGImagePropertyDPIWidth: @(144.0),
            (__bridge NSString *)kCGImagePropertyDPIHeight: @(144.0),
        };
        CGImageDestinationAddImage(dest, img, (__bridge CFDictionaryRef)props);
        if (!CGImageDestinationFinalize(dest)) {
            fprintf(stderr, "Failed to finalize PNG\n");
            return 1;
        }

        CFRelease(dest);
        CGImageRelease(img);
        CGContextRelease(ctx);
        CGColorSpaceRelease(cs);

        printf("Generated %s (%zux%zu @ 144 DPI) — leftPill=%.1fpt (text=%.1fpt), rightPill=%.1fpt (text=%.1fpt)\n",
               outPath.UTF8String, widthPx, heightPx, leftW, appLabelW, rightW, appsLabelW);
        return 0;
    }
}
