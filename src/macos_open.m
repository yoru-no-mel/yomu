#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>

extern void yomu_open_document(const char *path);
extern void yomu_scroll_phase(bool unphased, bool began);

@interface YomuOpenDocument : NSDocument
@end

@implementation YomuOpenDocument
- (BOOL)readFromURL:(NSURL *)url
             ofType:(NSString *)typeName
              error:(NSError **)outError {
    (void)typeName;
    (void)outError;

    if (!url.isFileURL || !url.fileSystemRepresentation) {
        return NO;
    }
    yomu_open_document(url.fileSystemRepresentation);
    return YES;
}
@end

@interface YomuOpenDocumentHandler : NSObject
- (void)openDocuments:(NSAppleEventDescriptor *)event
        withReplyEvent:(NSAppleEventDescriptor *)reply;
@end

@implementation YomuOpenDocumentHandler
- (void)openDocuments:(NSAppleEventDescriptor *)event
        withReplyEvent:(NSAppleEventDescriptor *)reply {
    (void)reply;

    NSAppleEventDescriptor *documents =
        [event paramDescriptorForKeyword:keyDirectObject];
    if (!documents) {
        return;
    }

    BOOL isList = documents.descriptorType == typeAEList;
    NSInteger count = isList ? documents.numberOfItems : 1;
    for (NSInteger index = 1; index <= count; ++index) {
        NSAppleEventDescriptor *document =
            isList ? [documents descriptorAtIndex:index] : documents;
        NSURL *url = document.fileURLValue;
        if (!url && document.stringValue.length > 0) {
            url = [NSURL fileURLWithPath:document.stringValue];
        }
        if (url.isFileURL && url.fileSystemRepresentation) {
            yomu_open_document(url.fileSystemRepresentation);
        }
    }
}
@end

void yomu_register_open_handler(void) {
    static YomuOpenDocumentHandler *handler;
    // Keep the document subclass in the linked executable. It is looked up by
    // name from Info.plist, so the linker otherwise sees no direct reference
    // and may strip it from the static Objective-C archive.
    (void)[YomuOpenDocument class];
    if (!handler) {
        handler = [YomuOpenDocumentHandler new];
    }
    [[NSAppleEventManager sharedAppleEventManager]
        setEventHandler:handler
           andSelector:@selector(openDocuments:withReplyEvent:)
         forEventClass:kCoreEventClass
            andEventID:kAEOpenDocuments];
}

void yomu_monitor_scroll(void) {
    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskScrollWheel
        handler:^NSEvent *(NSEvent *event) {
            if (event.hasPreciseScrollingDeltas) {
                NSEventPhase phase = event.phase;
                NSEventPhase momentum = event.momentumPhase;
                yomu_scroll_phase(phase == NSEventPhaseNone && momentum == NSEventPhaseNone,
                                  phase == NSEventPhaseBegan && momentum == NSEventPhaseNone);
            }
            return event;
        }];
}
